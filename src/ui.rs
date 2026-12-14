use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{
    Block, BorderType, Cell, Clear, Gauge, Padding, Paragraph, Row, Table, TableState, Wrap,
};

use crate::app::{App, Entry, Pane, Total, View};
use crate::slurm::{Job, Node, Usage};

const BACKGROUND: Color = Color::Indexed(234);
const PANEL: Color = Color::Indexed(235);
const STRIPE: Color = Color::Indexed(236);
const TRACK: Color = Color::Indexed(238);
const BORDER: Color = Color::Indexed(241);
const MUTED: Color = Color::Indexed(249);
const TEXT: Color = Color::Indexed(255);
const CYAN: Color = Color::LightCyan;
const GREEN: Color = Color::LightGreen;
const VIOLET: Color = Color::LightMagenta;
const AMBER: Color = Color::LightYellow;
const RED: Color = Color::LightRed;

const MIN_WIDTH: u16 = 60;
const MIN_HEIGHT: u16 = 16;
const WIDE_WIDTH: u16 = 120;

struct TableSpec {
    title: &'static str,
    empty: &'static str,
    headings: &'static [&'static str],
    widths: &'static [Constraint],
}

const NODES: TableSpec = TableSpec {
    title: "Nodes",
    empty: "No visible nodes",
    headings: &["Node", "State", "CPU", "Memory", "GPU"],
    widths: &[
        Constraint::Fill(2),
        Constraint::Fill(2),
        Constraint::Length(8),
        Constraint::Length(16),
        Constraint::Length(7),
    ],
};

const JOBS: TableSpec = TableSpec {
    title: "My jobs",
    empty: "No active jobs",
    headings: &[
        "ID",
        "Name",
        "State",
        "Partition",
        "Elapsed",
        "Node / Reason",
    ],
    widths: &[
        Constraint::Length(9),
        Constraint::Fill(2),
        Constraint::Length(11),
        Constraint::Length(9),
        Constraint::Length(8),
        Constraint::Fill(3),
    ],
};

pub fn draw(frame: &mut Frame, app: &mut App) {
    let area = frame.area();
    frame.render_widget(
        Block::default().style(Style::new().fg(TEXT).bg(BACKGROUND)),
        area,
    );
    if area.width < MIN_WIDTH || area.height < MIN_HEIGHT {
        frame.render_widget(
            Paragraph::new(format!(
                "Resize to {MIN_WIDTH}×{MIN_HEIGHT} or larger · q Quit"
            ))
            .wrap(Wrap { trim: true }),
            area,
        );
        return;
    }

    let wide = area.width >= WIDE_WIDTH;
    let [header, overview, totals, body, footer] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(5),
        Constraint::Min(8),
        Constraint::Length(1),
    ])
    .areas(area);
    draw_header(frame, header, app, wide);
    draw_overview_status(frame, overview, &app.nodes);

    let cards: [Rect; 3] = Layout::horizontal([Constraint::Fill(1); 3])
        .spacing(1)
        .areas(totals);
    let node_count = app.nodes.len();
    draw_total(
        frame,
        cards[0],
        "CPU",
        CYAN,
        &app.totals.cpu,
        node_count,
        count_label(app.totals.cpu.usage),
    );
    draw_total(
        frame,
        cards[1],
        "Memory",
        GREEN,
        &app.totals.memory,
        node_count,
        memory_label(app.totals.memory.usage),
    );
    let gpu = app.totals.gpu.usage;
    let gpu_label = if app.totals.gpu.reported_nodes == node_count && gpu.capacity == Some(0) {
        "No GPUs".to_owned()
    } else {
        count_label(gpu)
    };
    draw_total(
        frame,
        cards[2],
        "GPU",
        VIOLET,
        &app.totals.gpu,
        node_count,
        gpu_label,
    );

    if wide {
        let [nodes, jobs] = Layout::horizontal([Constraint::Percentage(46), Constraint::Fill(1)])
            .spacing(1)
            .areas(body);
        draw_table(
            frame,
            nodes,
            &mut app.nodes,
            &NODES,
            app.view == View::Nodes,
            node_row,
        );
        draw_table(
            frame,
            jobs,
            &mut app.jobs,
            &JOBS,
            app.view == View::Jobs,
            job_row,
        );
    } else {
        match app.view {
            View::Nodes => draw_table(frame, body, &mut app.nodes, &NODES, true, node_row),
            View::Jobs => draw_table(frame, body, &mut app.jobs, &JOBS, true, job_row),
        }
    }

    draw_footer(frame, footer, app);
    draw_details(frame, area, app);
}

fn draw_header(frame: &mut Frame, area: Rect, app: &App, wide: bool) {
    let info = Line::from(vec![
        Span::styled(app.user.as_str(), Style::new().fg(MUTED)),
        Span::styled(
            format!("  {}s ", app.interval),
            Style::new().fg(CYAN).bold(),
        ),
    ]);
    let right_width = info.width().min(usize::from(area.width / 2)) as u16;
    let [left, right] =
        Layout::horizontal([Constraint::Fill(1), Constraint::Length(right_width)]).areas(area);
    let mut title = Line::from(Span::styled(
        " slurm-monitor ",
        Style::new().fg(CYAN).bold(),
    ));
    if !wide {
        title.push_span(tab(" Nodes ", app.view == View::Nodes));
        title.push_span(tab(" My jobs ", app.view == View::Jobs));
    }
    frame.render_widget(title, left);
    frame.render_widget(info.right_aligned(), right);
}

fn draw_overview_status(frame: &mut Frame, area: Rect, nodes: &Pane<Node>) {
    let mut line = Line::from(vec![
        Span::styled(" Cluster allocation", Style::new().fg(TEXT).bold()),
        Span::styled(
            format!("  ·  {} nodes", nodes.len()),
            Style::new().fg(MUTED),
        ),
    ]);
    if nodes.error.is_some() {
        let status = match nodes.updated {
            Some(updated) => format!("  ·  Stale ({}s)", updated.elapsed().as_secs()),
            None => "  ·  Unavailable".to_owned(),
        };
        line.push_span(Span::styled(status, Style::new().fg(AMBER).bold()));
    }
    frame.render_widget(line, area);
}

fn tab(label: &'static str, selected: bool) -> Span<'static> {
    let style = if selected {
        Style::new().fg(BACKGROUND).bg(CYAN).bold()
    } else {
        Style::new().fg(MUTED)
    };
    Span::styled(label, style)
}

fn bordered() -> Block<'static> {
    Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(BORDER))
        .style(Style::new().bg(PANEL).fg(TEXT))
}

fn draw_total(
    frame: &mut Frame,
    area: Rect,
    label: &'static str,
    accent: Color,
    total: &Total,
    node_count: usize,
    amount: String,
) {
    let block = bordered()
        .title(Span::styled(
            format!(" {label} "),
            Style::new().fg(accent).bold(),
        ))
        .padding(Padding::horizontal(1));
    let [value, bar, coverage] =
        Layout::vertical([Constraint::Length(1); 3]).areas(block.inner(area));
    frame.render_widget(block, area);

    let ratio = total.usage.ratio();
    let mut amount = Line::from(Span::styled(amount, Style::new().fg(TEXT).bold()));
    if let Some(ratio) = ratio {
        let percent = format!("{:.0}%", ratio * 100.0);
        if amount.width() + percent.len() + 2 <= usize::from(value.width) {
            let padding = usize::from(value.width) - amount.width() - percent.len();
            amount.push_span(Span::styled(
                format!("{:>padding$}", percent),
                Style::new().fg(accent),
            ));
        }
    }
    frame.render_widget(amount, value);
    frame.render_widget(
        Gauge::default()
            .gauge_style(Style::new().fg(accent).bg(TRACK))
            .ratio(ratio.unwrap_or(0.0).min(1.0))
            .use_unicode(true)
            .label(""),
        bar,
    );
    if total.reported_nodes < node_count {
        frame.render_widget(
            Line::styled(
                format!("{} / {node_count} nodes", total.reported_nodes),
                Style::new().fg(AMBER),
            ),
            coverage,
        );
    }
}

fn draw_table<T: Entry>(
    frame: &mut Frame,
    area: Rect,
    pane: &mut Pane<T>,
    spec: &TableSpec,
    focused: bool,
    row: impl for<'a> Fn(&'a T) -> Row<'a>,
) {
    let count = if pane.filter.is_empty() {
        pane.len().to_string()
    } else {
        format!("{}/{} · /{}", pane.filtered_len(), pane.len(), pane.filter)
    };
    let (freshness, status_color) = match (pane.updated, pane.error.as_ref()) {
        (Some(updated), Some(_)) => (format!("stale · {}s", updated.elapsed().as_secs()), AMBER),
        (Some(updated), None) => (
            format!("updated {}s ago", updated.elapsed().as_secs()),
            MUTED,
        ),
        (None, Some(_)) => ("unavailable".into(), RED),
        (None, None) => ("querying".into(), MUTED),
    };
    let title = Line::from(vec![
        Span::styled(
            format!(" {} ", spec.title),
            Style::new().fg(if focused { CYAN } else { TEXT }).bold(),
        ),
        Span::styled(format!("{count}  ·  "), Style::new().fg(MUTED)),
        Span::styled(format!("{freshness} "), Style::new().fg(status_color)),
    ]);
    let mut block = bordered().title(title);
    if focused {
        block = block.border_style(Style::new().fg(CYAN));
    }
    let mut content = block.inner(area);
    frame.render_widget(block, area);
    if let Some(error) = &pane.error {
        let [message, rest] =
            Layout::vertical([Constraint::Length(1), Constraint::Fill(1)]).areas(content);
        frame.render_widget(
            Line::styled(format!(" {error}"), Style::new().fg(AMBER)),
            message,
        );
        content = rest;
    }
    if pane.filtered_len() == 0 {
        let message = if pane.updated.is_none() {
            "Waiting for Slurm data"
        } else if pane.filter.is_empty() {
            spec.empty
        } else {
            "No matching rows"
        };
        frame.render_widget(
            Line::styled(format!(" {message}"), Style::new().fg(MUTED)),
            content,
        );
        return;
    }

    let header = Row::new(spec.headings.iter().copied()).style(Style::new().fg(MUTED).bold());
    let (visible, selected) = pane.viewport(content.height.saturating_sub(1));
    let rows = visible.map(|index| {
        let style = if index % 2 == 0 { PANEL } else { STRIPE };
        row(pane.visible_row(index)).style(Style::new().bg(style))
    });
    let table = Table::new(rows, spec.widths.iter().copied())
        .header(header)
        .highlight_symbol("▌ ")
        .row_highlight_style(
            Style::new()
                .bg(if focused { Color::Indexed(24) } else { TRACK })
                .add_modifier(Modifier::BOLD),
        );
    frame.render_stateful_widget(
        table,
        content,
        &mut TableState::default().with_selected(selected),
    );
}

fn node_row(node: &Node) -> Row<'_> {
    Row::new([
        Cell::from(node.name.as_str()),
        Cell::from(node.state.as_str()).style(Style::new().fg(node_state_color(&node.state))),
        Cell::from(count_label(node.cpu)),
        Cell::from(memory_label(node.memory)),
        Cell::from(if node.gpu.capacity == Some(0) {
            "—".to_owned()
        } else {
            count_label(node.gpu)
        }),
    ])
}

fn job_row(job: &Job) -> Row<'_> {
    Row::new([
        Cell::from(job.id.as_str()),
        Cell::from(job.name.as_str()),
        Cell::from(job.state.as_str()).style(Style::new().fg(match job.state.as_str() {
            "RUNNING" => GREEN,
            "PENDING" | "SUSPENDED" => AMBER,
            _ => CYAN,
        })),
        Cell::from(job.partition.as_str()),
        Cell::from(job.elapsed.as_str()),
        Cell::from(job.node_or_reason.as_str()),
    ])
}

fn node_state_color(state: &str) -> Color {
    let has = |flag| state.split('+').any(|part| part == flag);
    if has("DOWN") || has("FAIL") || has("ERROR") || has("NOT_RESPONDING") {
        RED
    } else if has("DRAIN") || has("DEGRADED") || has("MAINTENANCE") {
        AMBER
    } else if has("IDLE") {
        GREEN
    } else if has("ALLOCATED") || has("MIXED") {
        CYAN
    } else {
        MUTED
    }
}

fn draw_footer(frame: &mut Frame, area: Rect, app: &App) {
    let line = if app.search.is_some() {
        Line::from(vec![
            Span::styled(" / ", Style::new().fg(CYAN).bold()),
            Span::raw(app.filter()),
            Span::styled("   Enter Apply  Esc Cancel", Style::new().fg(MUTED)),
        ])
    } else if app.detail_scroll.is_some() {
        Line::styled(" ↑↓ Scroll  Esc Close  q Quit", Style::new().fg(MUTED))
    } else {
        Line::styled(
            " Tab View  ↑↓ Move  / Find  Enter Details  +/- Rate  q Quit",
            Style::new().fg(MUTED),
        )
    };
    frame.render_widget(line, area);
}

fn draw_details(frame: &mut Frame, area: Rect, app: &mut App) {
    let Some(scroll) = &mut app.detail_scroll else {
        return;
    };
    let (title, details) = match app.view {
        View::Nodes => {
            let Some(node) = app.nodes.selected() else {
                return;
            };
            (
                node.name.as_str(),
                vec![
                    detail("State", node.state.as_str()),
                    detail("Partitions", node.partitions.as_str()),
                    detail("CPU allocated", count_label(node.cpu)),
                    detail(
                        "Memory allocated",
                        format!("{} MiB", count_label(node.memory)),
                    ),
                    detail("GPU allocated", count_label(node.gpu)),
                ],
            )
        }
        View::Jobs => {
            let Some(job) = app.jobs.selected() else {
                return;
            };
            (
                job.id.as_str(),
                vec![
                    detail("Name", job.name.as_str()),
                    detail("State", job.state.as_str()),
                    detail("Partition", job.partition.as_str()),
                    detail("Elapsed", job.elapsed.as_str()),
                    detail("Time limit", job.time_limit.as_str()),
                    detail("CPUs", job.cpus.as_str()),
                    detail("Nodes", job.nodes.as_str()),
                    detail("Node / Reason", job.node_or_reason.as_str()),
                ],
            )
        }
    };

    let width = (area.width - 4).min(88);
    let height = (area.height - 4).min(14);
    let popup = Rect::new(
        area.x + (area.width - width) / 2,
        area.y + (area.height - height) / 2,
        width,
        height,
    );
    let block = bordered()
        .border_style(Style::new().fg(CYAN))
        .title(Span::styled(
            format!(" {title} "),
            Style::new().fg(CYAN).bold(),
        ))
        .padding(Padding::new(1, 1, 1, 0));
    let content = block.inner(popup);
    let lines = details
        .iter()
        .map(|line| line.width().div_ceil(content.width.into()).max(1))
        .sum::<usize>();
    let max_scroll = u16::try_from(lines.saturating_sub(content.height.into())).unwrap_or(u16::MAX);
    *scroll = (*scroll).min(max_scroll);
    frame.render_widget(Clear, popup);
    frame.render_widget(block, popup);
    frame.render_widget(
        Paragraph::new(details)
            .wrap(Wrap { trim: false })
            .scroll((*scroll, 0)),
        content,
    );
}

fn detail<'a>(label: &str, value: impl Into<Span<'a>>) -> Line<'a> {
    Line::from(vec![
        Span::styled(format!("{label:<18}"), Style::new().fg(MUTED)),
        value.into(),
    ])
}

fn count_label(usage: Usage) -> String {
    format!(
        "{}/{}",
        amount(usage.allocated, 1),
        amount(usage.capacity, 1)
    )
}

fn memory_label(usage: Usage) -> String {
    if usage.allocated.is_none() && usage.capacity.is_none() {
        return "—".to_owned();
    }
    let total = usage.capacity.or(usage.allocated).unwrap_or(0);
    let (scale, unit) = match total {
        0..1024 => (1, "MiB"),
        1024..1048576 => (1024, "GiB"),
        _ => (1048576, "TiB"),
    };
    format!(
        "{}/{} {unit}",
        amount(usage.allocated, scale),
        amount(usage.capacity, scale)
    )
}

fn amount(amount: Option<u64>, scale: u64) -> String {
    match amount {
        Some(value) if value % scale == 0 => (value / scale).to_string(),
        Some(value) if value as f64 / (scale as f64) < 0.01 => "<0.01".to_owned(),
        Some(value) => format!("{:.2}", value as f64 / scale as f64)
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_owned(),
        None => "—".to_owned(),
    }
}
