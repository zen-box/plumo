//! Native vault explorer. Index lifetime is scoped to the open panel.
mod index;
use super::*;
use gpui_kit::component::Selectable;
use index::{Row, Snapshot};
use std::{collections::BTreeMap, sync::Arc};
use time::{Date, OffsetDateTime};

/// Explore shows vault views; AI and Collab form the separate note tools panel.
#[derive(Default, Clone, Copy, PartialEq)]
enum Tab {
    #[default]
    Graph,
    Table,
    Board,
    Calendar,
    Gallery,
    AI,
    Collab,
}
use Tab::*;

impl Tab {
    fn is_tool(self) -> bool {
        matches!(self, AI | Collab)
    }
}

#[derive(Default)]
pub(super) struct Explorer {
    pub(super) open: bool,
    tab: Tab,
    input: Option<Entity<InputState>>,
    _subscription: Option<Subscription>,
    ticket: Option<Arc<()>>,
    data: Snapshot,
    center: usize,
    month: Option<Date>,
    sort: usize,
    reverse: bool,
    extra: usize,
}

fn first(date: Date) -> Date {
    date.replace_day(1).unwrap()
}
fn shift(date: Date, next: bool) -> Option<Date> {
    if next {
        date.checked_add(time::Duration::days(31))
    } else {
        date.previous_day()
    }
    .map(first)
}
fn label(row: &Row) -> String {
    format!("{}  ·  {}", row.title, row.rel)
}

impl Workspace {
    /// Opens the note tools panel: local AI summaries, or the collab draft.
    /// Unlike Explore it never indexes the vault.
    pub(crate) fn open_note_tool(
        &mut self,
        collab: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.locked_screen {
            return;
        }
        self.close_overlays(cx);
        self.focus_handle.focus(window, cx);
        self.explorer = Explorer {
            open: true,
            tab: if collab { Collab } else { AI },
            ..Default::default()
        };
        cx.notify();
    }

    /// Opens Explore on the graph.
    pub(crate) fn open_explorer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.locked_screen {
            return;
        }
        self.close_overlays(cx);
        self.focus_handle.focus(window, cx);
        let hint = self
            .locale
            .t("筛选标题、路径或属性", "Filter by title, path or property");
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(hint));
        let subscription = cx.subscribe(&input, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.explorer.extra = 0;
                cx.notify();
            }
        });
        self.explorer = Explorer {
            open: true,
            input: Some(input),
            _subscription: Some(subscription),
            ..Default::default()
        };
        self.refresh_explorer(window, cx);
    }
    fn refresh_explorer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.locked_screen
            || protection::write_key(
                self.app_state.local_security_mode,
                self.local_unlock_key.as_ref(),
            )
            .is_err()
        {
            return;
        }
        let root = self.vault.root.clone();
        let notes = self.vault.notes.clone();
        let key = self.local_unlock_key;
        let active = self
            .active
            .and_then(|i| self.docs.get(i))
            .map(|d| d.path.clone());
        let edits = self
            .docs
            .iter()
            .filter(|d| d.dirty)
            .map(|d| (d.path.clone(), d.editor.read(cx).value().to_string()))
            .collect();
        let ticket = Arc::new(());
        let live = Arc::downgrade(&ticket);
        self.explorer.ticket = Some(ticket);
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let worker = live.clone();
            let data = cx
                .background_executor()
                .spawn(async move { index::collect(notes, edits, key.as_ref(), worker) })
                .await;
            this.update_in(cx, |this, _, cx| {
                if live.upgrade().is_none()
                    || this.locked_screen
                    || this.vault.root != root
                    || this.local_unlock_key != key
                {
                    return;
                }
                let panel = &mut this.explorer;
                panel.ticket = None;
                panel.center = data
                    .rows
                    .iter()
                    .position(|n| Some(&n.path) == active.as_ref())
                    .unwrap_or(0);
                panel.month = data
                    .rows
                    .get(panel.center)
                    .and_then(|r| r.date)
                    .or_else(|| data.rows.iter().find_map(|r| r.date))
                    .map(first);
                panel.data = data;
                panel.extra = 0;
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
    pub(super) fn close_explorer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.explorer = Default::default();
        self.focus_handle.focus(window, cx);
        cx.notify();
    }
    fn explore_note(&mut self, id: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.explorer.data.rows.get(id) else {
            return;
        };
        let path = row.path.clone();
        if !self.locked_screen && self.vault.index_of(&path).is_some() {
            self.close_explorer(window, cx);
            self.open_note(path, window, cx);
        } else {
            self.refresh_explorer(window, cx);
        }
    }
    pub(super) fn note_tools_open(&self) -> bool {
        self.explorer.open && self.explorer.tab.is_tool() && !self.locked_screen
    }

    pub(super) fn render_explorer(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = &self.explorer;
        if !p.open || self.locked_screen {
            return None;
        }
        let l = self.locale;
        let tools = p.tab.is_tool();
        let title = if tools {
            l.t("笔记工具", "Note tools")
        } else {
            l.t("探索", "Explore")
        };
        let mut tabs = h_flex()
            .gap_1()
            .flex_wrap()
            .flex_1()
            .min_w_0()
            .items_center()
            .child(
                div()
                    .px_2()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title),
            );
        for (i, (tab, icon, text)) in [
            (Graph, Lucide::Network, l.t("图谱", "Graph")),
            (Table, Lucide::Table, l.t("表格", "Table")),
            (Board, Lucide::Columns3, l.t("看板", "Board")),
            (Calendar, Lucide::Calendar, l.t("日历", "Calendar")),
            (Gallery, Lucide::LayoutGrid, l.t("画廊", "Gallery")),
            (
                AI,
                Lucide::Sparkles,
                l.t("AI 摘要与待办", "AI summary & tasks"),
            ),
            (Collab, Lucide::Users, l.t("本机协作", "Local collab")),
        ]
        .into_iter()
        .enumerate()
        .filter(|(_, (tab, ..))| tab.is_tool() == tools)
        {
            tabs = tabs.child(
                Button::new(("explore-tab", i))
                    .small()
                    .ghost()
                    .icon(icon)
                    .label(text)
                    .selected(tab == p.tab)
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.focus_handle.focus(window, cx);
                        this.explorer.tab = tab;
                        this.explorer.extra = 0;
                        cx.notify();
                    })),
            );
        }
        let content = match p.tab {
            AI => self.render_workflows(cx),
            Collab => self.render_collab(cx),
            _ => self.render_database(cx),
        };
        let panel = v_flex()
            .id("explorer-panel")
            .size_full()
            .p_3()
            .gap_3()
            .bg(cx.theme().background)
            .child(
                h_flex().items_start().gap_1().child(tabs).child(
                    Button::new("explore-close")
                        .ghost()
                        .small()
                        .icon(Lucide::X)
                        .tooltip(l.t("关闭", "Close"))
                        .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                            this.close_explorer(window, cx)
                        })),
                ),
            )
            .child(
                div()
                    .id(("explore-body", p.tab as usize))
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .text_sm()
                    .child(content),
            );
        let panel = if tools {
            panel.border_l_1().border_color(cx.theme().border)
        } else {
            panel.max_w(px(1440.)).mx_auto()
        };
        Some(panel.into_any_element())
    }
    fn render_database(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = &self.explorer;
        let l = self.locale;
        let rows = &p.data.rows;
        let input = p.input.as_ref().unwrap();
        let query = input.read(cx).value().trim().to_lowercase();
        let mut ids: Vec<_> = (0..rows.len())
            .filter(|&i| rows[i].matches(&query))
            .collect();
        if p.tab == Table {
            ids.sort_by(|&a, &b| {
                let (a, b) = (&rows[a], &rows[b]);
                match p.sort {
                    1 => a.status.cmp(&b.status),
                    2 => a.date.cmp(&b.date),
                    3 => a.tasks.1.cmp(&b.tasks.1),
                    _ => a.title.cmp(&b.title),
                }
            });
            if p.reverse {
                ids.reverse();
            }
        }
        let mut body = v_flex().gap_2().child(
            h_flex()
                .gap_2()
                .items_center()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(Input::new(input).small().cleanable(true)),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(format!("{} / {}", ids.len(), rows.len())),
                )
                .child(
                    Button::new("explore-refresh")
                        .ghost()
                        .small()
                        .icon(Lucide::RefreshCw)
                        .tooltip(l.t("刷新", "Refresh"))
                        .on_click(
                            cx.listener(|this, _: &ClickEvent, w, cx| this.refresh_explorer(w, cx)),
                        ),
                ),
        );
        if p.ticket.is_some() {
            return body
                .child(l.t("正在读取笔记…", "Reading notes…"))
                .into_any_element();
        }
        if p.data.failed > 0 {
            body = body.child(div().text_color(cx.theme().warning).child(format!(
                "{}: {}",
                l.t("无法读取", "Unreadable"),
                p.data.failed
            )));
        }
        if ids.is_empty() {
            return body
                .child(l.t("没有匹配的笔记", "No matching notes"))
                .into_any_element();
        }
        let limit = 60 + p.extra;
        let visible = &ids[..ids.len().min(limit)];
        match p.tab {
            Graph => {
                let center = if ids.contains(&p.center) {
                    p.center
                } else {
                    ids[0]
                };
                let r = &rows[center];
                let mut graph = h_flex().gap_2().items_center();
                for (side, caption, links) in [
                    (0, l.t("入链", "Incoming"), &r.incoming),
                    (1, l.t("出链", "Outgoing"), &r.outgoing),
                ] {
                    let mut group = v_flex().flex_1().min_w_0().gap_1().child(
                        div()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(format!("{caption} · {}", links.len())),
                    );
                    for &id in links.iter().take(limit) {
                        group = group.child(self.graph_node(id, side, cx));
                    }
                    if links.is_empty() {
                        group = group.child("∅");
                    }
                    if side == 1 {
                        graph = graph
                            .child(Icon::new(Lucide::ChevronRight).small())
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .bg(cx.theme().list_active)
                                    .rounded_md()
                                    .p_2()
                                    .gap_1()
                                    .child(
                                        div()
                                            .truncate()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .child(r.title.clone()),
                                    )
                                    .child(div().truncate().text_xs().child(r.rel.clone()))
                                    .child(
                                        Button::new("graph-open")
                                            .small()
                                            .ghost()
                                            .icon(Lucide::ArrowUpRight)
                                            .label(l.t("打开笔记", "Open note"))
                                            .on_click(cx.listener(
                                                move |this, _: &ClickEvent, w, cx| {
                                                    this.explore_note(center, w, cx)
                                                },
                                            )),
                                    ),
                            )
                            .child(Icon::new(Lucide::ChevronRight).small());
                    }
                    graph = graph.child(group);
                }
                body = body.child(graph).child(
                    div()
                        .border_t_1()
                        .border_color(cx.theme().border)
                        .pt_2()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(l.t("笔记节点", "Notes")),
                );
                for &id in visible {
                    body = body.child(self.graph_node(id, 2, cx));
                }
            }
            Table => {
                let mut header = h_flex().gap_2().px_2();
                for (i, title) in [
                    l.t("笔记", "Note"),
                    l.t("状态", "Status"),
                    l.t("日期", "Date"),
                    l.t("任务", "Tasks"),
                ]
                .into_iter()
                .enumerate()
                {
                    header = header.child(
                        div()
                            .when(i == 0, |s| s.flex_1())
                            .when(i != 0, |s| s.w(px(105.)))
                            .child(
                                Button::new(("sort", i))
                                    .small()
                                    .ghost()
                                    .label(title)
                                    .icon(Lucide::ArrowUpDown)
                                    .selected(p.sort == i)
                                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                        let p = &mut this.explorer;
                                        p.reverse = p.sort == i && !p.reverse;
                                        p.sort = i;
                                        cx.notify();
                                    })),
                            ),
                    );
                }
                body = body.child(header);
                for &id in visible {
                    let r = &rows[id];
                    let mut line = h_flex()
                        .gap_2()
                        .child(div().flex_1().min_w_0().truncate().child(label(r)));
                    for value in [
                        r.status.clone(),
                        r.date.map(|d| d.to_string()).unwrap_or_default(),
                        format!("{}/{}", r.tasks.0, r.tasks.1),
                    ] {
                        line = line.child(div().w(px(105.)).truncate().child(value));
                    }
                    let props = r
                        .props
                        .iter()
                        .map(|(k, v)| format!("{k}: {v}"))
                        .collect::<Vec<_>>()
                        .join("   ·   ");
                    body = body.child(
                        v_flex()
                            .id(("db-row", id))
                            .cursor_pointer()
                            .p_2()
                            .border_t_1()
                            .border_color(cx.theme().border)
                            .hover(|s| s.bg(cx.theme().list_hover))
                            .child(line)
                            .when(!props.is_empty(), |s| {
                                s.child(
                                    div()
                                        .text_xs()
                                        .text_color(cx.theme().muted_foreground)
                                        .truncate()
                                        .child(props),
                                )
                            })
                            .on_click(cx.listener(move |this, _: &ClickEvent, w, cx| {
                                this.explore_note(id, w, cx)
                            })),
                    );
                }
            }
            Board => {
                let mut groups = BTreeMap::<&str, Vec<usize>>::new();
                for &id in visible {
                    groups.entry(&rows[id].status).or_default().push(id);
                }
                let mut board = h_flex().items_start().flex_wrap().gap_3();
                for (status, group) in groups {
                    let name = if status.is_empty() {
                        l.t("未分类", "Unsorted")
                    } else {
                        status
                    };
                    let mut col = v_flex().w(px(200.)).gap_2().child(
                        div()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(format!("{name} · {}", group.len())),
                    );
                    for id in group {
                        col = col.child(self.note_card(id, cx));
                    }
                    board = board.child(col);
                }
                body = body.child(board);
            }
            Gallery => {
                let mut gallery = h_flex().flex_wrap().items_start().gap_3();
                for &id in visible {
                    gallery = gallery.child(self.note_card(id, cx));
                }
                body = body.child(gallery);
            }
            Calendar => return body.child(self.calendar(&ids, cx)).into_any_element(),
            _ => unreachable!(),
        }
        if ids.len() > limit {
            body = body.child(
                Button::new("explorer-more")
                    .ghost()
                    .small()
                    .label(l.t("加载更多", "Load more"))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.explorer.extra += 60;
                        cx.notify();
                    })),
            );
        }
        body.into_any_element()
    }
    fn graph_node(&self, id: usize, side: usize, cx: &mut Context<Self>) -> AnyElement {
        let r = &self.explorer.data.rows[id];
        h_flex()
            .id(("graph-node", id * 3 + side))
            .gap_1()
            .p_1()
            .rounded_md()
            .cursor_pointer()
            .bg(cx.theme().secondary)
            .hover(|s| s.bg(cx.theme().list_active))
            .child(Icon::new(Lucide::FileText).small())
            .child(div().flex_1().min_w_0().truncate().child(label(r)))
            .child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(format!("{} → {}", r.incoming.len(), r.outgoing.len())),
            )
            .on_click(cx.listener(move |this, _: &ClickEvent, w, cx| {
                this.explorer.center = id;
                if let Some(input) = &this.explorer.input {
                    input.update(cx, |s, cx| s.set_value("", w, cx));
                }
                cx.notify();
            }))
            .into_any_element()
    }
    fn note_card(&self, id: usize, cx: &mut Context<Self>) -> AnyElement {
        let r = &self.explorer.data.rows[id];
        v_flex()
            .id(("note-card", id))
            .w(px(200.))
            .p_2()
            .gap_1()
            .cursor_pointer()
            .border_1()
            .border_color(cx.theme().border)
            .rounded_md()
            .hover(|s| s.bg(cx.theme().list_hover))
            .child(
                div()
                    .truncate()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(r.title.clone()),
            )
            .child(
                div()
                    .text_xs()
                    .truncate()
                    .text_color(cx.theme().muted_foreground)
                    .child(r.rel.clone()),
            )
            .child(
                div()
                    .text_xs()
                    .h(px(48.))
                    .overflow_hidden()
                    .child(r.preview.clone()),
            )
            .child(
                div()
                    .text_xs()
                    .truncate()
                    .text_color(cx.theme().info)
                    .child(format!(
                        "{}   {}   {}/{}",
                        r.status,
                        r.date.map(|d| d.to_string()).unwrap_or_default(),
                        r.tasks.0,
                        r.tasks.1
                    )),
            )
            .on_click(cx.listener(move |this, _: &ClickEvent, w, cx| this.explore_note(id, w, cx)))
            .into_any_element()
    }
    fn calendar(&self, ids: &[usize], cx: &mut Context<Self>) -> AnyElement {
        let p = &self.explorer;
        let l = self.locale;
        let month = p
            .month
            .unwrap_or_else(|| first(OffsetDateTime::now_utc().date()));
        let mut months = BTreeMap::<Date, Vec<usize>>::new();
        for &id in ids {
            if let Some(date) = p.data.rows[id].date {
                months.entry(date).or_default().push(id);
            }
        }
        if months.is_empty() {
            return div()
                .child(l.t("没有有效的日期属性", "No dated notes"))
                .into_any_element();
        }
        let mut bar = h_flex().items_center().gap_2().child(format!(
            "{}-{:02}",
            month.year(),
            month.month() as u8
        ));
        for (next, icon, tip) in [
            (false, Lucide::ChevronLeft, l.t("上月", "Previous month")),
            (true, Lucide::ChevronRight, l.t("下月", "Next month")),
        ] {
            bar = bar.child(
                Button::new(("month", next as usize))
                    .small()
                    .ghost()
                    .icon(icon)
                    .tooltip(tip)
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        if let Some(m) = shift(month, next) {
                            this.explorer.month = Some(m);
                        }
                        cx.notify();
                    })),
            );
        }
        let mut grid = v_flex().gap_1().child(bar);
        let mut labels = h_flex().gap_1();
        for day in l
            .t("一 二 三 四 五 六 日", "Mon Tue Wed Thu Fri Sat Sun")
            .split_whitespace()
        {
            labels = labels.child(div().flex_1().text_xs().child(day.to_owned()));
        }
        grid = grid.child(labels);
        let offset = month.weekday().number_days_from_monday() as usize;
        for week in 0usize..6 {
            let mut line = h_flex().items_start().gap_1();
            let mut seen = false;
            for col in 0..7 {
                let day = (week * 7 + col + 1).saturating_sub(offset) as u8;
                let mut cell = v_flex()
                    .flex_1()
                    .min_w_0()
                    .min_h(px(56.))
                    .p_1()
                    .border_t_1()
                    .border_color(cx.theme().border)
                    .text_xs();
                if let Ok(d) = month.replace_day(day) {
                    seen = true;
                    cell = cell.child(d.day().to_string());
                    for &id in months.get(&d).into_iter().flatten() {
                        cell = cell.child(
                            div()
                                .id(("event", id))
                                .truncate()
                                .text_color(cx.theme().info)
                                .cursor_pointer()
                                .hover(|s| s.bg(cx.theme().list_hover))
                                .child(p.data.rows[id].title.clone())
                                .on_click(cx.listener(move |this, _: &ClickEvent, w, cx| {
                                    this.explore_note(id, w, cx)
                                })),
                        );
                    }
                }
                line = line.child(cell);
            }
            if seen {
                grid = grid.child(line);
            }
        }
        grid.into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use time::Month;

    #[test]
    fn month_navigation_roundtrips_across_new_year_and_leap_day() {
        let mut month = Date::from_calendar_date(2023, Month::December, 1).unwrap();
        for next in [Month::January, Month::February, Month::March] {
            let date = shift(month, true).unwrap();
            assert_eq!(date.to_calendar_date(), (2024, next, 1));
            assert_eq!(shift(date, false), Some(month));
            month = date;
        }
    }
}
