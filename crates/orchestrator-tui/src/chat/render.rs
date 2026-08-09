use std::borrow::Cow;

use ratatui::{
    Frame,
    layout::{Constraint, Flex, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Clear, List, ListItem, ListState, Paragraph, Wrap},
};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

use super::state::DIRTY_DRAFT_QUIT_SHORT_WARNING;
use crate::chat::{
    AttentionSeverity, FocusPane, LayoutMode, Overlay, OverlayDocument, WorkspaceSnapshot,
    WorkspaceState, cancel_document, cancel_metrics, compute_layout, integration_document,
    modal_geometry, plan_document, review_metrics,
};
use crate::terminal_text::escape_terminal_text;

const MAX_RENDERED_MESSAGES: usize = 100;
const MAX_TAIL_RENDER_UNITS: usize = u16::MAX as usize;
const CONVERSATION_CAP_NOTICE: &str =
    "earlier loaded messages are omitted from this conversation tail";
const VISUAL_TAIL_NOTICE: &str = "earlier rendered rows are outside this visible tail";
const DURABLE_HISTORY_NOTICE: &str = "older durable messages are outside this loaded window";

pub(super) fn render_workspace(
    frame: &mut Frame<'_>,
    snapshot: &WorkspaceSnapshot,
    state: &WorkspaceState,
) {
    let layout = compute_layout(frame.area(), state.primary_view());
    if layout.mode == LayoutMode::TooSmall {
        render_compact(
            frame,
            layout.compact_status.unwrap_or(frame.area()),
            snapshot,
            state,
        );
        if let Some(overlay @ Overlay::CancelConfirmation { .. }) = state.overlay() {
            render_overlay(frame, frame.area(), overlay, snapshot, state);
        }
        return;
    }
    render_header(frame, layout.header, snapshot);
    if let Some(area) = layout.task_graph {
        render_tasks(frame, area, snapshot, state);
    }
    if let Some(area) = layout.conversation {
        render_conversation(frame, area, snapshot, state);
    }
    if let Some(area) = layout.inspector {
        render_inspector(frame, area, snapshot, state);
    }
    if let Some(area) = layout.composer {
        render_composer(frame, area, snapshot, state);
    }
    if let Some(overlay) = state.overlay() {
        render_overlay(frame, frame.area(), overlay, snapshot, state);
    }
}

fn render_header(frame: &mut Frame<'_>, area: Rect, snapshot: &WorkspaceSnapshot) {
    let connectivity = match snapshot.daemon {
        crate::chat::DaemonConnectivity::Online => "daemon online",
        crate::chat::DaemonConnectivity::Stale => "daemon stale - READ ONLY",
        crate::chat::DaemonConnectivity::Offline => "daemon offline - READ ONLY",
    };
    let text = format!(
        " COLAY - session: {} - {} running / {} blocked - {} ",
        snapshot.session_title, snapshot.running_count, snapshot.blocked_count, connectivity
    );
    frame.render_widget(
        Paragraph::new(text).style(Style::default().add_modifier(Modifier::BOLD)),
        area,
    );
}

fn render_tasks(
    frame: &mut Frame<'_>,
    area: Rect,
    snapshot: &WorkspaceSnapshot,
    state: &WorkspaceState,
) {
    let title = focused_title("TASK GRAPH", state.focus() == FocusPane::Tasks);
    let mut items = snapshot
        .tasks
        .iter()
        .map(|task| {
            ListItem::new(vec![
                Line::from(format!(
                    "{} {} {}",
                    task.state_symbol, task.state, task.title
                )),
                Line::from(format!("    {}", task.dependency_status)),
            ])
        })
        .collect::<Vec<_>>();
    if snapshot.tasks.is_empty() {
        items.push(ListItem::new("No tasks; type a goal"));
    }
    if !snapshot.attention.is_empty() {
        items.push(ListItem::new(Line::from(Span::styled(
            "ATTENTION",
            Style::default().add_modifier(Modifier::BOLD),
        ))));
        items.extend(snapshot.attention.iter().map(|attention| {
            let symbol = match attention.severity {
                AttentionSeverity::Info => "i",
                AttentionSeverity::Warning => "!",
                AttentionSeverity::Critical => "!!",
            };
            ListItem::new(format!(" {symbol} {}", attention.label))
        }));
    }
    let mut list_state =
        ListState::default().with_selected(state.selected_task().and_then(|selected| {
            snapshot
                .tasks
                .iter()
                .position(|task| task.task_id == selected)
        }));
    frame.render_stateful_widget(
        List::new(items)
            .block(panel(title))
            .highlight_symbol("> ")
            .highlight_style(Style::default().add_modifier(Modifier::BOLD)),
        area,
        &mut list_state,
    );
}

fn render_conversation(
    frame: &mut Frame<'_>,
    area: Rect,
    snapshot: &WorkspaceSnapshot,
    state: &WorkspaceState,
) {
    let title = focused_title("CONVERSATION", state.focus() == FocusPane::Conversation);
    if snapshot.messages.is_empty() {
        frame.render_widget(
            Paragraph::new("No messages; type a goal below and press Enter").block(panel(title)),
            area,
        );
        return;
    }
    let end = snapshot
        .messages
        .len()
        .saturating_sub(state.conversation_scroll());
    let start = end.saturating_sub(MAX_RENDERED_MESSAGES);
    let mut notices = vec![if state.conversation_scroll() == 0 {
        "newest loaded tail".to_owned()
    } else {
        "older loaded view; Down returns toward newest".to_owned()
    }];
    if start > 0 {
        notices.push(CONVERSATION_CAP_NOTICE.to_owned());
    }
    if snapshot.has_older_messages {
        notices.push(DURABLE_HISTORY_NOTICE.to_owned());
    }
    let mut lines = Vec::new();
    for (index, message) in snapshot.messages[start..end].iter().enumerate() {
        if index > 0 {
            lines.push(Line::default());
        }
        let target = message
            .task_id
            .as_deref()
            .map(|task_id| format!(" [{task_id}]"))
            .unwrap_or_default();
        let state_suffix = if message.state == "final" {
            String::new()
        } else {
            format!(" ({})", message.state)
        };
        lines.push(Line::from(Span::styled(
            format!("{}{}{}", message.role, target, state_suffix),
            Style::default().add_modifier(Modifier::BOLD),
        )));
        if message.folded {
            lines.push(Line::from(format!("[tool] {}", message.content)));
        } else {
            lines.push(Line::from(message.content.as_str()));
        }
    }
    render_tail_panel(frame, area, title, notices, lines, VISUAL_TAIL_NOTICE);
}

fn render_inspector(
    frame: &mut Frame<'_>,
    area: Rect,
    snapshot: &WorkspaceSnapshot,
    state: &WorkspaceState,
) {
    let title = focused_title("INSPECTOR", state.focus() == FocusPane::Inspector);
    let lines = state.selected_task().map_or_else(
        || vec![Line::from("No task; select one")],
        |selected_task| {
            let Some(inspector) = snapshot
                .inspector
                .as_ref()
                .filter(|inspector| inspector.task_id == selected_task)
            else {
                return vec![Line::from(format!(
                    "Inspector details for {} are loading or unavailable",
                    escape_terminal_text(selected_task)
                ))];
            };
            let mut lines = vec![
                Line::from(Span::styled(
                    inspector.task_id.as_str(),
                    Style::default().add_modifier(Modifier::BOLD),
                )),
                Line::from(inspector.state.as_str()),
                Line::from(format!("provider  {}", inspector.provider)),
                Line::from(format!(
                    "profile   {}/{}",
                    inspector.profile, inspector.effort
                )),
                Line::from(format!("progress  {}", inspector.progress)),
                Line::from(format!("elapsed   {}", inspector.elapsed)),
                Line::from(format!("schedule  {}", inspector.schedule)),
                Line::default(),
                Line::from("DEPENDENCIES"),
            ];
            lines.extend(
                inspector
                    .dependencies
                    .iter()
                    .map(|value| Line::from(format!("- {value}"))),
            );
            lines.push(Line::default());
            lines.push(Line::from("INSTRUCTIONS"));
            if inspector.instructions.is_empty() {
                lines.push(Line::from("- none"));
            } else {
                lines.extend(
                    inspector
                        .instructions
                        .iter()
                        .map(|value| Line::from(format!("- {value}"))),
                );
            }
            lines.push(Line::default());
            lines.push(Line::from(format!("worktree {}", inspector.worktree)));
            lines.push(Line::from(format!(
                "files    {}",
                inspector.changed_files.len()
            )));
            lines.extend(
                inspector
                    .tests
                    .iter()
                    .map(|value| Line::from(format!("test     {value}"))),
            );
            lines
        },
    );
    frame.render_widget(
        Paragraph::new(lines)
            .block(panel(title))
            .wrap(Wrap { trim: false }),
        area,
    );
}

fn render_composer(
    frame: &mut Frame<'_>,
    area: Rect,
    snapshot: &WorkspaceSnapshot,
    state: &WorkspaceState,
) {
    let footer = composer_footer(
        area.width,
        snapshot.read_only_reason.as_deref(),
        state.feedback(),
        state.dirty_draft_quit_confirmation_armed(),
    );
    let viewport = state.composer_viewport(area.width);
    let input = if state.composer().is_empty() {
        "Message or /command..."
    } else {
        viewport.text.as_str()
    };
    let lines = vec![
        Line::from(format!(
            "{}to: {}",
            if state.focus() == FocusPane::Composer {
                "> "
            } else {
                "  "
            },
            state.composer_target().label()
        )),
        Line::from(input),
        Line::from(footer),
    ];
    frame.render_widget(Paragraph::new(lines), area);
    let editor_is_active = matches!(state.overlay(), None | Some(Overlay::CommandPalette));
    if area.width >= 2
        && area.height >= 2
        && state.focus() == FocusPane::Composer
        && editor_is_active
    {
        frame.set_cursor_position((
            area.x.saturating_add(viewport.cursor_column),
            area.y.saturating_add(1),
        ));
    }
}

fn render_compact(
    frame: &mut Frame<'_>,
    area: Rect,
    snapshot: &WorkspaceSnapshot,
    state: &WorkspaceState,
) {
    let inner_width = area.width.saturating_sub(2);
    let inner_height = area.height.saturating_sub(2);
    let dimension = format!("terminal {}x{}; required 60x8", area.width, area.height);
    let resize = match (area.width < 60, area.height < 8) {
        (true, true) => "resize: width >=60, height >=8",
        (true, false) => "resize: width >=60",
        (false, true) => "resize: height >=8",
        (false, false) => "interactive size available",
    }
    .to_owned();
    let reason = snapshot.read_only_reason.as_deref();
    let (daemon, execution) = match snapshot.daemon {
        crate::chat::DaemonConnectivity::Online if reason.is_some() => (
            format!("daemon online [READ ONLY] {}", reason.unwrap_or_default()),
            "execution may continue; controls disabled".to_owned(),
        ),
        crate::chat::DaemonConnectivity::Online => (
            "daemon online".to_owned(),
            "execution may continue; controls enabled".to_owned(),
        ),
        crate::chat::DaemonConnectivity::Stale => (
            format!("daemon stale [READ ONLY] {}", reason.unwrap_or_default()),
            "execution status unknown; controls disabled".to_owned(),
        ),
        crate::chat::DaemonConnectivity::Offline => (
            format!("daemon offline [READ ONLY] {}", reason.unwrap_or_default()),
            "execution status unknown; controls disabled".to_owned(),
        ),
    };
    let feedback = if state.dirty_draft_quit_confirmation_armed() {
        Some(DIRTY_DRAFT_QUIT_SHORT_WARNING.to_owned())
    } else {
        state
            .feedback()
            .map(|feedback| format!("{} {}", feedback.level.label(), feedback.message))
    };
    let exit = if state.composer().is_empty() {
        "q/Esc/Ctrl+C: exit"
    } else if state.dirty_draft_quit_confirmation_available(area) {
        "q/Esc: exit | Ctrl+C twice"
    } else {
        "q/Esc: exit | resize for Ctrl+C"
    }
    .to_owned();
    let prioritized = match (inner_height, feedback) {
        (0, _) => Vec::new(),
        (1, Some(feedback)) => vec![feedback],
        (1, None) => vec![exit],
        (2, Some(feedback)) => vec![feedback, exit],
        (2, None) => vec![daemon, exit],
        (3, Some(feedback)) => vec![daemon, feedback, exit],
        (3, None) => vec![daemon, execution, exit],
        (4, Some(feedback)) => vec![dimension, daemon, feedback, exit],
        (4, None) => vec![dimension, daemon, execution, exit],
        (_, Some(feedback)) => vec![dimension, resize, daemon, feedback, exit],
        (_, None) => vec![dimension, resize, daemon, execution, exit],
    };
    let text = prioritized
        .into_iter()
        .map(|line| Line::from(truncate_to_width(&line, inner_width)))
        .collect::<Vec<_>>();
    frame.render_widget(Paragraph::new(text).block(panel(" COMPACT ")), area);
}

fn composer_footer(
    width: u16,
    read_only_reason: Option<&str>,
    feedback: Option<&crate::chat::ActionFeedback>,
    dirty_draft_quit_confirmation_armed: bool,
) -> String {
    if dirty_draft_quit_confirmation_armed {
        return truncate_to_width(
            &match read_only_reason {
                Some(_) => format!("[READ ONLY] {DIRTY_DRAFT_QUIT_SHORT_WARNING}"),
                None => DIRTY_DRAFT_QUIT_SHORT_WARNING.to_owned(),
            },
            width,
        );
    }
    match (read_only_reason, feedback) {
        (Some(reason), Some(feedback)) => {
            let labels = format!("[READ ONLY] {}", feedback.level.label());
            let available = usize::from(width)
                .saturating_sub(UnicodeWidthStr::width(labels.as_str()).saturating_add(1));
            if available < 3 {
                return truncate_to_width(&labels, width);
            }
            let descriptions = available - 3;
            let reason_width = descriptions.div_ceil(2);
            let feedback_width = descriptions / 2;
            truncate_to_width(
                &format!(
                    "{labels} {} | {}",
                    truncate_to_width(reason, u16::try_from(reason_width).unwrap_or(u16::MAX)),
                    truncate_to_width(
                        &feedback.message,
                        u16::try_from(feedback_width).unwrap_or(u16::MAX)
                    )
                ),
                width,
            )
        }
        (Some(reason), None) => truncate_to_width(&format!("[READ ONLY] {reason}"), width),
        (None, Some(feedback)) => truncate_to_width(
            &format!("{} {}", feedback.level.label(), feedback.message),
            width,
        ),
        (None, None) => {
            truncate_to_width("Enter send | Ctrl+T target | / commands | ? help", width)
        }
    }
}

fn truncate_to_width(value: &str, width: u16) -> String {
    let width = usize::from(width);
    if UnicodeWidthStr::width(value) <= width {
        return value.to_owned();
    }
    if width == 0 {
        return String::new();
    }
    let body_width = width.saturating_sub(1);
    let mut used: usize = 0;
    let mut output = String::new();
    for grapheme in value.graphemes(true) {
        let grapheme_width = UnicodeWidthStr::width(grapheme);
        if used.saturating_add(grapheme_width) > body_width {
            break;
        }
        output.push_str(grapheme);
        used = used.saturating_add(grapheme_width);
    }
    output.push('…');
    output
}

fn render_tail_panel(
    frame: &mut Frame<'_>,
    area: Rect,
    title: impl Into<String>,
    mut notices: Vec<String>,
    content: Vec<Line<'_>>,
    clipping_notice: &'static str,
) {
    let block = panel(title);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let (content, content_was_bounded) = bound_tail_lines(content, MAX_TAIL_RENDER_UNITS);
    if content_was_bounded && !notices.iter().any(|notice| notice == clipping_notice) {
        notices.push(clipping_notice.to_owned());
    }
    let base_notice_lines = string_lines(&notices);
    let base_notice_height = wrapped_line_count(&base_notice_lines, inner.width);
    let content_height = wrapped_line_count(&content, inner.width);
    if content_height
        > usize::from(inner.height)
            .saturating_sub(base_notice_height.min(usize::from(inner.height)))
        && !notices.iter().any(|notice| notice == clipping_notice)
    {
        notices.push(clipping_notice.to_owned());
    }

    let notice_lines = string_lines(&notices);
    let maximum_notice_height = if content.is_empty() {
        usize::from(inner.height)
    } else {
        usize::from(inner.height.saturating_sub(1))
    };
    let notice_height = wrapped_line_count(&notice_lines, inner.width).min(maximum_notice_height);
    let notice_height = u16::try_from(notice_height).unwrap_or(inner.height);
    let [notice_area, content_area] =
        Layout::vertical([Constraint::Length(notice_height), Constraint::Min(0)]).areas(inner);
    if notice_area.height > 0 {
        frame.render_widget(
            Paragraph::new(notice_lines).wrap(Wrap { trim: false }),
            notice_area,
        );
    }
    if content_area.height == 0 || content.is_empty() {
        return;
    }
    let total = wrapped_line_count(&content, content_area.width);
    let tail_scroll = total.saturating_sub(usize::from(content_area.height));
    let Ok(tail_scroll) = u16::try_from(tail_scroll) else {
        let (fallback, _) = bound_tail_lines(content, usize::from(content_area.height));
        frame.render_widget(
            Paragraph::new(fallback).wrap(Wrap { trim: false }),
            content_area,
        );
        return;
    };
    frame.render_widget(
        Paragraph::new(content)
            .wrap(Wrap { trim: false })
            .scroll((tail_scroll, 0)),
        content_area,
    );
}

fn bound_tail_lines(lines: Vec<Line<'_>>, maximum_units: usize) -> (Vec<Line<'_>>, bool) {
    let mut remaining = maximum_units;
    let mut bounded = Vec::with_capacity(lines.len().min(maximum_units));
    let mut clipped = false;

    for line in lines.into_iter().rev() {
        if remaining == 0 {
            clipped = true;
            break;
        }
        let (line, units, line_was_clipped) = bound_line_tail(line, remaining);
        bounded.push(line);
        remaining = remaining.saturating_sub(units);
        if line_was_clipped {
            clipped = true;
            break;
        }
    }
    bounded.reverse();
    (bounded, clipped)
}

fn bound_line_tail(mut line: Line<'_>, maximum_units: usize) -> (Line<'_>, usize, bool) {
    let mut remaining = maximum_units;
    let mut retained = Vec::with_capacity(line.spans.len());
    let mut clipped = false;
    let mut retained_graphemes: usize = 0;

    for span in line.spans.into_iter().rev() {
        if span.content.is_empty() {
            continue;
        }
        if remaining == 0 {
            clipped = true;
            break;
        }
        let (start, graphemes, has_earlier) = grapheme_suffix(&span.content, remaining);
        retained_graphemes = retained_graphemes.saturating_add(graphemes);
        remaining = remaining.saturating_sub(graphemes);
        retained.push(span_suffix(span, start));
        if has_earlier {
            clipped = true;
            break;
        }
    }
    retained.reverse();
    line.spans = retained;
    let units = retained_graphemes.max(1);
    (line, units, clipped)
}

fn grapheme_suffix(value: &str, maximum: usize) -> (usize, usize, bool) {
    let mut graphemes = value.grapheme_indices(true).rev();
    let mut start = value.len();
    let mut retained = 0;
    while retained < maximum {
        let Some((index, _)) = graphemes.next() else {
            return (start, retained, false);
        };
        start = index;
        retained = retained.saturating_add(1);
    }
    (start, retained, graphemes.next().is_some())
}

fn span_suffix(span: Span<'_>, start: usize) -> Span<'_> {
    if start == 0 {
        return span;
    }
    let Span { content, style } = span;
    let content = match content {
        Cow::Borrowed(value) => Cow::Borrowed(&value[start..]),
        Cow::Owned(value) => Cow::Owned(value[start..].to_owned()),
    };
    Span { content, style }
}

fn wrapped_line_count(lines: &[Line<'_>], width: u16) -> usize {
    if width == 0 || lines.is_empty() {
        return 0;
    }
    Paragraph::new(lines.to_vec())
        .wrap(Wrap { trim: false })
        .line_count(width)
}

fn render_overlay(
    frame: &mut Frame<'_>,
    area: Rect,
    overlay: &Overlay,
    snapshot: &WorkspaceSnapshot,
    state: &WorkspaceState,
) {
    if render_exact_action_overlay(frame, area, overlay, snapshot, state) {
        return;
    }
    let overlay_area = centered_rect(area, 72, 70);
    match overlay {
        Overlay::TaskSwitcher { selected_index, .. } => {
            render_task_switcher(frame, overlay_area, snapshot, *selected_index);
            return;
        }
        Overlay::TargetPicker { selected_index, .. } => {
            render_target_picker(frame, overlay_area, snapshot, *selected_index);
            return;
        }
        Overlay::FullLog => {
            render_loaded_log(frame, overlay_area, snapshot);
            return;
        }
        _ => {}
    }
    let (title, lines) = match overlay {
        Overlay::TaskSwitcher { .. }
        | Overlay::TargetPicker { .. }
        | Overlay::ApprovalConfirmation { .. }
        | Overlay::IntegrationApprovalConfirmation { .. }
        | Overlay::CancelConfirmation { .. }
        | Overlay::FullLog => unreachable!(),
        Overlay::Overview => (
            " ORCHESTRATION OVERVIEW ",
            vec![
                Line::from(format!("session  {}", snapshot.session_title)),
                Line::from(format!("state    {}", snapshot.session_state)),
                Line::from(format!("tasks    {}", snapshot.tasks.len())),
                Line::from(format!("attention {}", snapshot.attention.len())),
            ],
        ),
        Overlay::CommandPalette => (
            " COMMAND PALETTE ",
            vec![
                Line::from("/tasks /plan /integrate /approve /resolve"),
                Line::from("/pause /resume /cancel /handover"),
                Line::from("/provider /admin"),
            ],
        ),
        Overlay::Help => (
            " HELP ",
            vec![
                Line::from("Tab/Shift+Tab panes | j/k tasks/pickers | Enter select/send"),
                Line::from("Review: arrows PageUp/PageDown Home/End"),
                Line::from("Ctrl+P tasks | Ctrl+O overview | Ctrl+L log"),
                Line::from("Ctrl+T target | Ctrl+Space pause/resume | / commands"),
                Line::from("Esc close | q quit outside composer"),
            ],
        ),
        Overlay::Inspector { task_id } => {
            let lines = snapshot
                .inspector
                .as_ref()
                .filter(|inspector| inspector.task_id == *task_id)
                .map_or_else(
                    || {
                        vec![Line::from(format!(
                            "Inspector details for {task_id} are loading or unavailable"
                        ))]
                    },
                    |inspector| {
                        vec![
                            Line::from(inspector.task_id.as_str()),
                            Line::from(inspector.state.as_str()),
                            Line::from(format!("{}/{}", inspector.profile, inspector.effort)),
                        ]
                    },
                );
            (" INSPECTOR ", lines)
        }
    };
    frame.render_widget(Clear, overlay_area);
    frame.render_widget(
        Paragraph::new(lines)
            .block(panel(title))
            .wrap(Wrap { trim: false }),
        overlay_area,
    );
}

fn render_loaded_log(frame: &mut Frame<'_>, area: Rect, snapshot: &WorkspaceSnapshot) {
    frame.render_widget(Clear, area);
    if snapshot.messages.is_empty() {
        render_tail_panel(
            frame,
            area,
            " LOADED LOG ",
            vec!["No messages in this loaded window".to_owned()],
            Vec::new(),
            VISUAL_TAIL_NOTICE,
        );
        return;
    }

    let mut notices = vec!["newest loaded log tail".to_owned()];
    if snapshot.messages.len() > MAX_RENDERED_MESSAGES {
        notices.push("earlier loaded messages are omitted from this log tail".to_owned());
    }
    if snapshot.has_older_messages {
        notices.push(DURABLE_HISTORY_NOTICE.to_owned());
    }
    let lines = snapshot
        .messages
        .iter()
        .rev()
        .take(MAX_RENDERED_MESSAGES)
        .rev()
        .map(|message| Line::from(format!("{}: {}", message.role, message.content)))
        .collect();
    render_tail_panel(
        frame,
        area,
        " LOADED LOG ",
        notices,
        lines,
        VISUAL_TAIL_NOTICE,
    );
}

fn render_exact_action_overlay(
    frame: &mut Frame<'_>,
    area: Rect,
    overlay: &Overlay,
    snapshot: &WorkspaceSnapshot,
    state: &WorkspaceState,
) -> bool {
    match overlay {
        Overlay::ApprovalConfirmation {
            revision_id,
            proposal_hash,
            scroll,
            ..
        } => {
            let document = snapshot
                .plan_approval
                .as_ref()
                .filter(|plan| {
                    plan.revision_id == *revision_id && plan.proposal_hash == *proposal_hash
                })
                .map(plan_document);
            render_review_overlay(
                frame,
                area,
                document.as_ref(),
                *scroll,
                snapshot,
                state,
                false,
            );
            true
        }
        Overlay::IntegrationApprovalConfirmation {
            batch_id,
            preview_hash,
            scroll,
            ..
        } => {
            let card = snapshot
                .integration_approval
                .as_ref()
                .filter(|card| card.batch_id == *batch_id && card.preview_hash == *preview_hash);
            let resolution_available = card.is_some_and(|card| card.resolution_available);
            let document = card.map(integration_document);
            render_review_overlay(
                frame,
                area,
                document.as_ref(),
                *scroll,
                snapshot,
                state,
                resolution_available,
            );
            true
        }
        Overlay::CancelConfirmation { task_id } => {
            render_cancel_overlay(frame, area, task_id, snapshot, state);
            true
        }
        _ => false,
    }
}

fn render_cancel_overlay(
    frame: &mut Frame<'_>,
    area: Rect,
    task_id: &str,
    snapshot: &WorkspaceSnapshot,
    state: &WorkspaceState,
) {
    let document = cancel_document(task_id);
    let geometry = modal_geometry(area, &document);
    let metrics = cancel_metrics(&document, geometry);
    frame.render_widget(Clear, geometry.modal);
    if geometry.identity.width > 0 && geometry.identity.height > 0 {
        frame.render_widget(
            Paragraph::new(string_lines(&document.identity))
                .block(panel(document.title))
                .wrap(Wrap { trim: false }),
            geometry.identity,
        );
    }
    if geometry.footer.width == 0 || geometry.footer.height == 0 {
        return;
    }
    let footer = if !state.cancel_confirmation_layout_ready(area) || !metrics.fully_visible {
        vec![
            "[LOCKED] resize to review full task identity".to_owned(),
            "cancel action unavailable until fully visible".to_owned(),
            "n/Esc close without cancelling".to_owned(),
        ]
    } else if state.cancel_confirmation_ready(snapshot, area) {
        document.body
    } else if snapshot.read_only_reason.is_some() {
        vec![
            "[LOCKED] workspace is read only".to_owned(),
            "cancel action is unavailable".to_owned(),
            "n/Esc close without cancelling".to_owned(),
        ]
    } else {
        vec![
            "[LOCKED] captured task is unavailable".to_owned(),
            "cancel action was not retargeted".to_owned(),
            "n/Esc close without cancelling".to_owned(),
        ]
    };
    let footer = if let Some(feedback) = state.feedback() {
        let feedback = if state.dirty_draft_quit_confirmation_armed() {
            DIRTY_DRAFT_QUIT_SHORT_WARNING.to_owned()
        } else {
            format!("{} {}", feedback.level.label(), feedback.message)
        };
        let status = footer
            .first()
            .cloned()
            .unwrap_or_else(|| "[LOCKED] cancel action unavailable".to_owned());
        let close = footer
            .iter()
            .find(|line| line.contains("n/Esc"))
            .cloned()
            .unwrap_or_else(|| "n/Esc close without cancelling".to_owned());
        vec![feedback, status, close]
    } else {
        footer
    };
    frame.render_widget(Paragraph::new(string_lines(&footer)), geometry.footer);
}

fn render_review_overlay(
    frame: &mut Frame<'_>,
    area: Rect,
    document: Option<&OverlayDocument>,
    scroll: usize,
    snapshot: &WorkspaceSnapshot,
    state: &WorkspaceState,
    resolution_available: bool,
) {
    let Some(document) = document else {
        let overlay_area = centered_rect(area, 72, 40);
        frame.render_widget(Clear, overlay_area);
        frame.render_widget(
            Paragraph::new("Approval card changed or disappeared. Reopen /approve.")
                .block(panel(" STALE REVIEW "))
                .wrap(Wrap { trim: false }),
            overlay_area,
        );
        return;
    };
    let geometry = modal_geometry(area, document);
    let metrics = review_metrics(document, geometry);
    frame.render_widget(Clear, geometry.modal);
    if geometry.identity.width > 0 && geometry.identity.height > 0 {
        frame.render_widget(
            Paragraph::new(string_lines(&document.identity))
                .block(panel(document.title))
                .wrap(Wrap { trim: false }),
            geometry.identity,
        );
    }
    if geometry.body.width > 0 && geometry.body.height > 0 {
        frame.render_widget(panel(" AUTHORITATIVE BODY "), geometry.body);
    }
    if geometry.body_inner.width > 0 && geometry.body_inner.height > 0 {
        let scroll_u16 = if metrics.safe_scroll {
            u16::try_from(scroll.min(metrics.max_scroll)).unwrap_or_default()
        } else {
            0
        };
        frame.render_widget(
            Paragraph::new(string_lines(&document.body))
                .wrap(Wrap { trim: false })
                .scroll((scroll_u16, 0)),
            geometry.body_inner,
        );
    }
    if geometry.footer.height == 0 || geometry.footer.width == 0 {
        return;
    }
    let status = if !document.approvable {
        if resolution_available {
            "[BLOCKED] /resolve available after reviewing blockers".to_owned()
        } else {
            "[BLOCKED] source remediation required".to_owned()
        }
    } else if !metrics.safe_scroll {
        if geometry.body_inner.height == 0 {
            "[LOCKED] no visible review body".to_owned()
        } else {
            "[LOCKED] document exceeds safe review scroll limit".to_owned()
        }
    } else if state.confirmation_ready(snapshot, area) {
        match document.title {
            " APPROVE EXACT TASK GRAPH? " => "[READY] y approve exact plan".to_owned(),
            _ => "[READY] y approve exact integration".to_owned(),
        }
    } else {
        "[LOCKED] review to end before y".to_owned()
    };
    let position = if metrics.safe_scroll {
        let current_scroll = scroll.min(metrics.max_scroll);
        let first = current_scroll.saturating_add(1);
        let last = current_scroll
            .saturating_add(usize::from(geometry.body_inner.height))
            .min(metrics.total_visual_lines);
        format!("line {first}-{last}/{}", metrics.total_visual_lines)
    } else {
        format!("line 0/{}", metrics.total_visual_lines)
    };
    frame.render_widget(
        Paragraph::new(vec![
            Line::from(status),
            Line::from(position),
            Line::from("Up/Down PageUp/PageDown Home/End"),
        ]),
        geometry.footer,
    );
}

fn string_lines(values: &[String]) -> Vec<Line<'_>> {
    values
        .iter()
        .map(|value| Line::from(value.as_str()))
        .collect()
}

fn render_task_switcher(
    frame: &mut Frame<'_>,
    area: Rect,
    snapshot: &WorkspaceSnapshot,
    selected_index: Option<usize>,
) {
    let items = if snapshot.tasks.is_empty() {
        vec![ListItem::new("No tasks yet; send a goal in Composer")]
    } else {
        snapshot
            .tasks
            .iter()
            .enumerate()
            .map(|(index, task)| {
                ListItem::new(format!(
                    "{}: {} {}",
                    index + 1,
                    task.state_symbol,
                    task.title
                ))
            })
            .collect()
    };
    render_selection_list(frame, area, " TASK SWITCHER ", items, selected_index);
}

fn render_target_picker(
    frame: &mut Frame<'_>,
    area: Rect,
    snapshot: &WorkspaceSnapshot,
    selected_index: usize,
) {
    let mut items = vec![
        ListItem::new("o: orchestrator"),
        ListItem::new("a: all running"),
    ];
    items.extend(
        snapshot
            .tasks
            .iter()
            .enumerate()
            .map(|(index, task)| ListItem::new(format!("{}: {}", index + 1, task.task_id))),
    );
    render_selection_list(
        frame,
        area,
        " COMPOSER TARGET ",
        items,
        Some(selected_index),
    );
}

fn render_selection_list(
    frame: &mut Frame<'_>,
    area: Rect,
    title: &'static str,
    items: Vec<ListItem<'_>>,
    selected_index: Option<usize>,
) {
    let mut list_state = ListState::default().with_selected(selected_index);
    frame.render_widget(Clear, area);
    frame.render_stateful_widget(
        List::new(items)
            .block(panel(title))
            .highlight_symbol("> ")
            .highlight_style(Style::default().add_modifier(Modifier::BOLD)),
        area,
        &mut list_state,
    );
}

fn centered_rect(area: Rect, horizontal_percent: u16, vertical_percent: u16) -> Rect {
    let [area] = Layout::horizontal([Constraint::Percentage(horizontal_percent)])
        .flex(Flex::Center)
        .areas(area);
    let [area] = Layout::vertical([Constraint::Percentage(vertical_percent)])
        .flex(Flex::Center)
        .areas(area);
    area
}

fn focused_title(title: &str, focused: bool) -> String {
    if focused {
        format!("> {title} <")
    } else {
        format!(" {title} ")
    }
}

fn panel(title: impl Into<String>) -> Block<'static> {
    Block::default()
        .borders(Borders::ALL)
        .title(title.into())
        .border_style(Style::default().fg(Color::White))
}

#[cfg(test)]
mod tests {
    use std::io;

    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use ratatui::{
        Terminal, TerminalOptions, Viewport,
        backend::{CrosstermBackend, TestBackend},
        buffer::Cell,
        layout::{Position, Rect},
        text::Line,
    };
    use unicode_segmentation::UnicodeSegmentation;

    use super::{
        DIRTY_DRAFT_QUIT_SHORT_WARNING, MAX_TAIL_RENDER_UNITS, bound_tail_lines, render_composer,
        render_tail_panel, render_workspace,
    };
    use crate::chat::{
        ActionFeedback, AttentionItem, AttentionSeverity, DaemonConnectivity, FocusPane,
        IntegrationApprovalCard, IntegrationSourceSummary, Overlay, PlanApprovalCard,
        PlanNodeSummary, TaskInspector, TaskSummary, TimelineEntry, UiEffect, WorkspaceSnapshot,
        WorkspaceState, plan_document,
    };

    fn snapshot() -> WorkspaceSnapshot {
        WorkspaceSnapshot {
            repository: "colay".to_owned(),
            session_id: "session-01".to_owned(),
            session_title: "auth-refactor".to_owned(),
            session_state: "running".to_owned(),
            daemon: DaemonConnectivity::Online,
            running_count: 1,
            blocked_count: 1,
            tasks: vec![TaskSummary {
                task_id: "task-03".to_owned(),
                title: "tests".to_owned(),
                state: "RUNNING".to_owned(),
                state_symbol: "*".to_owned(),
                dependency_status: "task-01 done".to_owned(),
                needs_attention: true,
                primary_control: Some(crate::chat::TaskPrimaryControl::Pause),
            }],
            messages: vec![TimelineEntry {
                ordinal: 1,
                message_id: "message-01".to_owned(),
                task_id: Some("task-03".to_owned()),
                role: "agent".to_owned(),
                kind: "tool_summary".to_owned(),
                state: "final".to_owned(),
                content: "cargo test: 31 passed".to_owned(),
                created_at: "2026-07-21T00:00:00Z".to_owned(),
                folded: true,
            }],
            attention: vec![AttentionItem {
                key: "attention-01".to_owned(),
                task_id: Some("task-03".to_owned()),
                severity: AttentionSeverity::Warning,
                label: "1 approval".to_owned(),
            }],
            inspector: Some(TaskInspector {
                task_id: "task-03".to_owned(),
                state: "RUNNING".to_owned(),
                provider: "codex".to_owned(),
                profile: "premium".to_owned(),
                effort: "high".to_owned(),
                progress: "60%".to_owned(),
                elapsed: "4m".to_owned(),
                dependencies: vec!["task-01 done".to_owned()],
                schedule: "active claim".to_owned(),
                instructions: vec!["#1 applied: update tests".to_owned()],
                worktree: ".worktrees/task-03".to_owned(),
                changed_files: vec!["tests/auth.rs".to_owned()],
                tests: vec!["31 passed".to_owned()],
            }),
            ..WorkspaceSnapshot::default()
        }
    }

    fn rendered_text(
        width: u16,
        height: u16,
        snapshot: &WorkspaceSnapshot,
        state: &WorkspaceState,
    ) -> Result<String, io::Error> {
        let backend = TestBackend::new(width, height);
        let mut terminal = Terminal::new(backend)?;
        terminal.draw(|frame| render_workspace(frame, snapshot, state))?;
        Ok(terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(Cell::symbol)
            .collect())
    }

    fn rendered_cursor(
        width: u16,
        height: u16,
        snapshot: &WorkspaceSnapshot,
        state: &WorkspaceState,
    ) -> Result<Position, io::Error> {
        let backend = TestBackend::new(width, height);
        let mut terminal = Terminal::new(backend)?;
        terminal.draw(|frame| render_workspace(frame, snapshot, state))?;
        terminal.get_cursor_position()
    }

    #[test]
    fn command_palette_shows_every_live_command_and_no_unavailable_control() -> Result<(), io::Error>
    {
        let snapshot = snapshot();
        let mut state = WorkspaceState::default();
        state.set_focus(FocusPane::Tasks);
        state.handle_key(
            KeyEvent::new(KeyCode::Char('/'), KeyModifiers::NONE),
            &snapshot,
            Rect::new(0, 0, 80, 24),
        );

        for width in [60, 80, 110] {
            let rendered = rendered_text(width, 24, &snapshot, &state)?;
            for command in [
                "/tasks",
                "/plan",
                "/integrate",
                "/approve",
                "/resolve",
                "/pause",
                "/resume",
                "/cancel",
                "/handover",
                "/provider",
                "/admin",
            ] {
                assert!(
                    rendered.contains(command),
                    "{command} is not visible at width {width}: {rendered}"
                );
            }
            for unavailable in ["/retry", "/checkpoint"] {
                assert!(
                    !rendered.contains(unavailable),
                    "{unavailable} was advertised at width {width}: {rendered}"
                );
            }
        }
        Ok(())
    }

    fn cursor_after_render_from(
        width: u16,
        height: u16,
        initial: Position,
        snapshot: &WorkspaceSnapshot,
        state: &WorkspaceState,
    ) -> Result<Position, io::Error> {
        let backend = TestBackend::new(width, height);
        let mut terminal = Terminal::new(backend)?;
        terminal.set_cursor_position(initial)?;
        terminal.draw(|frame| render_workspace(frame, snapshot, state))?;
        terminal.get_cursor_position()
    }

    fn composer_cursor_in_area(
        area: Rect,
        initial: Position,
        snapshot: &WorkspaceSnapshot,
        state: &WorkspaceState,
    ) -> Result<Position, io::Error> {
        let backend = TestBackend::new(30, 12);
        let mut terminal = Terminal::new(backend)?;
        terminal.set_cursor_position(initial)?;
        terminal.draw(|frame| render_composer(frame, area, snapshot, state))?;
        terminal.get_cursor_position()
    }

    fn long_plan_snapshot() -> WorkspaceSnapshot {
        let mut snapshot = snapshot();
        snapshot.plan_approval = Some(PlanApprovalCard {
            revision_id: "revision-with-a-long-identity-01".to_owned(),
            proposal_hash: "a".repeat(64),
            objective: "Review wrapped authoritative content".repeat(4),
            in_scope: vec!["alpha, beta".to_owned(), "gamma".to_owned()],
            out_of_scope: vec!["external telemetry".to_owned()],
            acceptance_criteria: vec!["all visible rows reviewed".to_owned()],
            verification_commands: vec!["cargo test -p orchestrator-tui".to_owned()],
            requirement_revision_id: Some("requirement-01".to_owned()),
            validation_hash: Some("b".repeat(64)),
            git_root_redacted: Some("C:/redacted/repository/root".to_owned()),
            base_commit: Some("c".repeat(40)),
            validation_checks: vec!["check-one".to_owned(), "check-two".to_owned()],
            required_approvals: vec!["exact plan approval".to_owned()],
            nodes: (1..=8)
                .map(|number| PlanNodeSummary {
                    key: format!("node-key-marker-{number:02}"),
                    title: format!("node-title-marker-{number:02}"),
                    objective: format!("node-objective-marker-{number:02}-unique"),
                    dependencies: if number == 1 {
                        Vec::new()
                    } else {
                        vec![format!("node-key-marker-{:02}", number - 1)]
                    },
                    constraints: vec![
                        format!("node-constraint-alpha-marker-{number:02}"),
                        format!("node-constraint-omega-marker-{number:02}"),
                    ],
                    acceptance_criteria: vec![format!("node-acceptance-marker-{number:02}")],
                    provider: format!("node-provider-marker-{number:02}"),
                    profile: format!("node-profile-marker-{number:02}"),
                    write_scopes: vec![format!("node-write-scope-marker-{number:02}")],
                    repository_wide_write_scope: number % 2 == 0,
                    risks: vec![format!("node-risk-marker-{number:02}")],
                    parallel_safety: format!("node-parallel-safety-marker-{number:02}"),
                })
                .collect(),
            proposed_parallelism: 3,
            risks: vec!["top-level risk".to_owned()],
        });
        snapshot
    }

    fn open_approval(
        state: &mut WorkspaceState,
        snapshot: &WorkspaceSnapshot,
        width: u16,
        height: u16,
    ) {
        state.set_focus(FocusPane::Composer);
        state.set_composer("/approve");
        state.handle_key(
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            snapshot,
            Rect::new(0, 0, width, height),
        );
    }

    fn long_blocked_integration_snapshot() -> WorkspaceSnapshot {
        let mut snapshot = snapshot();
        snapshot.integration_approval = Some(IntegrationApprovalCard {
            batch_id: "blocked-batch-reachability".to_owned(),
            preview_hash: "c".repeat(64),
            base_revision: "d".repeat(40),
            destination: ".colay/integration/reachability".to_owned(),
            sources: (1..=6)
                .map(|number| IntegrationSourceSummary {
                    task_id: format!("source-task-{number}"),
                    checkpoint_id: format!("source-checkpoint-{number}"),
                    verification_id: format!("source-verification-{number}"),
                    diff_sha256: format!("{number}").repeat(64),
                    changed_files: vec![
                        format!("src/reachable-{number}-alpha.rs"),
                        format!("src/reachable-{number}-omega.rs"),
                    ],
                })
                .collect(),
            blockers: vec![
                "blocker-path-overlap-unique".to_owned(),
                "blocker-verification-unique".to_owned(),
            ],
            approvable: false,
            resolution_available: true,
        });
        snapshot
    }

    fn review_scroll(overlay: Option<&Overlay>) -> Option<usize> {
        match overlay {
            Some(
                Overlay::ApprovalConfirmation { scroll, .. }
                | Overlay::IntegrationApprovalConfirmation { scroll, .. },
            ) => Some(*scroll),
            _ => None,
        }
    }

    fn scroll_through_review(
        width: u16,
        height: u16,
        snapshot: &WorkspaceSnapshot,
        state: &mut WorkspaceState,
    ) -> Result<String, io::Error> {
        let mut frames = Vec::new();
        for _ in 0..512 {
            frames.push(rendered_text(width, height, snapshot, state)?);
            let before = review_scroll(state.overlay());
            state.handle_key(
                KeyEvent::new(KeyCode::PageDown, KeyModifiers::NONE),
                snapshot,
                Rect::new(0, 0, width, height),
            );
            let after = review_scroll(state.overlay());
            if after == before {
                return Ok(frames.join("\n"));
            }
        }
        Err(io::Error::other("review did not reach its final scroll"))
    }

    fn assert_reachable_at_size(
        corpus: &str,
        expected: &str,
        width: u16,
        height: u16,
        field_kind: &str,
    ) {
        assert!(
            corpus.contains(expected),
            "missing reachable {field_kind} `{expected}` at {width}x{height}"
        );
    }

    fn assert_dependency_reachable(
        corpus: &str,
        index: usize,
        number: usize,
        width: u16,
        height: u16,
    ) {
        let dependency_count = usize::from(number > 1);
        let dependency_length = format!("nodes[{index}].dependencies.len: {dependency_count}");
        assert_reachable_at_size(
            corpus,
            &dependency_length,
            width,
            height,
            "dependency boundary",
        );
        if number == 1 {
            assert!(!corpus.contains("nodes[0].dependencies[0]"));
            return;
        }
        let dependency = format!(
            "nodes[{index}].dependencies[0] [18]: node-key-marker-{:02}",
            number - 1
        );
        assert_reachable_at_size(
            corpus,
            &dependency,
            width,
            height,
            "path-qualified dependency",
        );
    }

    #[test]
    fn wide_layout_renders_three_panes_attention_and_explicit_target() -> Result<(), io::Error> {
        let snapshot = snapshot();
        let mut state = WorkspaceState::default();
        state.reconcile_snapshot(&snapshot);
        for width in [110, 160] {
            let text = rendered_text(width, 40, &snapshot, &state)?;
            for expected in [
                "COLAY",
                "TASK GRAPH",
                "CONVERSATION",
                "INSPECTOR",
                "ATTENTION",
                "to: orchestrator",
                "* RUNNING",
                "daemon online",
                "schedule  active claim",
            ] {
                assert!(text.contains(expected), "missing `{expected}` at {width}");
            }
        }
        let tall = rendered_text(160, 50, &snapshot, &state)?;
        assert!(tall.contains("#1 applied: update tests"));
        Ok(())
    }

    #[test]
    fn focused_composer_places_unicode_aware_cursor_at_every_supported_size()
    -> Result<(), io::Error> {
        let snapshot = snapshot();
        for (width, height, input_y) in [(60, 20, 18), (80, 24, 22), (110, 30, 28), (160, 50, 48)] {
            for (input, expected_x) in [("abc", 3), ("한글", 4), ("🙂a", 3)] {
                let mut state = WorkspaceState::default();
                state.set_composer(input);

                assert_eq!(
                    rendered_cursor(width, height, &snapshot, &state)?,
                    Position::new(expected_x, input_y),
                    "wrong cursor for `{input}` at {width}x{height}"
                );
            }

            let mut state = WorkspaceState::default();
            state.set_composer("x".repeat(usize::from(width) + 8));
            assert_eq!(
                rendered_cursor(width, height, &snapshot, &state)?,
                Position::new(width - 1, input_y),
                "long-input cursor escaped {width}x{height}"
            );
            let text = rendered_text(width, height, &snapshot, &state)?;
            assert!(text.contains(&"x".repeat(usize::from(width - 1))));
        }
        Ok(())
    }

    #[test]
    fn composer_cursor_respects_nonzero_origin_combining_graphemes_and_middle_edits()
    -> Result<(), io::Error> {
        let snapshot = snapshot();
        let mut state = WorkspaceState::default();
        state.set_composer("Ae\u{301}🙂z");
        state.handle_key(
            KeyEvent::new(KeyCode::Left, KeyModifiers::NONE),
            &snapshot,
            Rect::new(0, 0, 80, 24),
        );
        state.handle_key(
            KeyEvent::new(KeyCode::Left, KeyModifiers::NONE),
            &snapshot,
            Rect::new(0, 0, 80, 24),
        );

        assert_eq!(
            composer_cursor_in_area(
                Rect::new(5, 4, 10, 3),
                Position::new(1, 1),
                &snapshot,
                &state,
            )?,
            Position::new(7, 5)
        );
        Ok(())
    }

    #[test]
    fn composer_rectangles_smaller_than_two_cells_do_not_place_a_cursor() -> Result<(), io::Error> {
        let snapshot = snapshot();
        let state = WorkspaceState::default();
        let sentinel = Position::new(9, 9);
        for area in [
            Rect::new(3, 3, 0, 0),
            Rect::new(3, 3, 1, 3),
            Rect::new(3, 3, 3, 1),
        ] {
            assert_eq!(
                composer_cursor_in_area(area, sentinel, &snapshot, &state)?,
                sentinel
            );
        }
        Ok(())
    }

    #[test]
    fn only_the_editor_overlay_keeps_the_composer_caret_visible() -> Result<(), io::Error> {
        let snapshot = snapshot();
        let sentinel = Position::new(7, 6);

        let mut command_palette = WorkspaceState::default();
        command_palette.set_composer("abc");
        command_palette.set_focus(FocusPane::Tasks);
        command_palette.handle_key(
            KeyEvent::new(KeyCode::Char('/'), KeyModifiers::NONE),
            &snapshot,
            Rect::new(0, 0, 80, 24),
        );
        command_palette.set_focus(FocusPane::Composer);
        assert!(matches!(
            command_palette.overlay(),
            Some(Overlay::CommandPalette)
        ));
        assert_eq!(
            cursor_after_render_from(80, 24, sentinel, &snapshot, &command_palette)?,
            Position::new(1, 22)
        );

        let mut overview = WorkspaceState::default();
        overview.set_composer("abc");
        overview.handle_key(
            KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL),
            &snapshot,
            Rect::new(0, 0, 80, 24),
        );
        assert_eq!(
            cursor_after_render_from(80, 24, sentinel, &snapshot, &overview)?,
            sentinel
        );
        Ok(())
    }

    #[test]
    fn composer_cursor_is_not_moved_when_composer_is_hidden_or_unfocused() -> Result<(), io::Error>
    {
        let snapshot = snapshot();
        let sentinel = Position::new(7, 6);

        let compact =
            cursor_after_render_from(59, 30, sentinel, &snapshot, &WorkspaceState::default())?;
        assert_eq!(compact, sentinel);

        let mut unfocused = WorkspaceState::default();
        unfocused.set_focus(FocusPane::Tasks);
        unfocused.set_composer("draft");
        let normal = cursor_after_render_from(80, 24, sentinel, &snapshot, &unfocused)?;
        assert_eq!(normal, sentinel);
        Ok(())
    }

    #[test]
    fn zero_and_tiny_geometry_render_without_panicking() -> Result<(), io::Error> {
        for (width, height) in [(0, 0), (0, 1), (1, 0), (1, 1)] {
            let text = rendered_text(width, height, &snapshot(), &WorkspaceState::default())?;
            assert_eq!(
                text.chars().count(),
                usize::from(width) * usize::from(height)
            );
        }
        Ok(())
    }

    #[test]
    fn compact_mode_reports_exact_dimension_and_connectivity_limits() -> Result<(), io::Error> {
        for (width, height, resize) in [
            (59, 30, "resize: width >=60"),
            (80, 7, "resize: height >=8"),
            (59, 7, "resize: width >=60, height >=8"),
        ] {
            let text = rendered_text(width, height, &snapshot(), &WorkspaceState::default())?;
            assert!(text.contains(&format!("terminal {width}x{height}; required 60x8")));
            assert!(text.contains(resize));
            assert!(text.contains("daemon online"));
            assert!(text.contains("execution may continue"));
            assert!(!text.contains("status unknown"));
        }

        for daemon in [DaemonConnectivity::Stale, DaemonConnectivity::Offline] {
            let mut unavailable = snapshot();
            unavailable.daemon = daemon;
            unavailable.read_only_reason = Some("maintenance".to_owned());
            let text = rendered_text(80, 7, &unavailable, &WorkspaceState::default())?;
            assert!(text.contains("[READ ONLY] maintenance"));
            assert!(text.contains("execution status unknown; controls disabled"));
            assert!(!text.contains("execution may continue"));
        }

        let mut online_read_only = snapshot();
        online_read_only.read_only_reason = Some("policy lock".to_owned());
        let text = rendered_text(80, 7, &online_read_only, &WorkspaceState::default())?;
        assert!(text.contains("daemon online [READ ONLY] policy lock"));
        assert!(text.contains("execution may continue; controls disabled"));
        Ok(())
    }

    #[test]
    fn compact_minimum_height_prioritizes_execution_controls_and_exit() -> Result<(), io::Error> {
        let long_reason = "refresh failed after the repository daemon pipe closed unexpectedly; controls remain disabled until a valid refresh";
        for (width, daemon, expected_daemon, expected_execution) in [
            (
                59,
                DaemonConnectivity::Stale,
                "daemon stale [READ ONLY]",
                "execution status unknown; controls disabled",
            ),
            (
                59,
                DaemonConnectivity::Offline,
                "daemon offline [READ ONLY]",
                "execution status unknown; controls disabled",
            ),
            (
                80,
                DaemonConnectivity::Offline,
                "daemon offline [READ ONLY]",
                "execution status unknown; controls disabled",
            ),
        ] {
            let mut snapshot = snapshot();
            snapshot.daemon = daemon;
            snapshot.read_only_reason = Some(long_reason.to_owned());
            let text = rendered_text(width, 7, &snapshot, &WorkspaceState::default())?;
            assert!(text.contains(&format!("terminal {width}x7; required 60x8")));
            assert!(text.contains(expected_daemon));
            assert!(text.contains("refresh failed"));
            assert!(text.contains(expected_execution));
            assert!(text.contains("q/Esc/Ctrl+C: exit"));
            assert!(!text.contains("session:"));
            assert!(!text.contains("running /"));
        }

        let online = rendered_text(59, 7, &snapshot(), &WorkspaceState::default())?;
        assert!(online.contains("daemon online"));
        assert!(online.contains("execution may continue; controls enabled"));
        assert!(online.contains("q/Esc/Ctrl+C: exit"));
        Ok(())
    }

    #[test]
    fn compact_reducer_feedback_names_the_missing_dimension() {
        let snapshot = snapshot();
        for (width, height, expected) in [
            (59, 30, "width"),
            (80, 7, "height"),
            (59, 7, "width and height"),
        ] {
            let mut state = WorkspaceState::default();
            let effect = state.handle_key(
                KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE),
                &snapshot,
                Rect::new(0, 0, width, height),
            );
            let UiEffect::Feedback(feedback) = effect else {
                assert!(
                    matches!(effect, UiEffect::Feedback(_)),
                    "compact input did not return feedback at {width}x{height}"
                );
                continue;
            };
            assert!(feedback.message.contains(expected));
            assert!(feedback.message.contains("60x8"));
        }
    }

    #[test]
    fn feedback_severity_cannot_hide_the_read_only_guard() -> Result<(), io::Error> {
        let mut snapshot = snapshot();
        snapshot.daemon = DaemonConnectivity::Offline;
        snapshot.read_only_reason = Some("refresh failed; controls disabled".to_owned());
        for feedback in [
            ActionFeedback::info("informational detail"),
            ActionFeedback::warning("warning detail"),
            ActionFeedback::error(
                "dispatch outcome unknown and this deliberately long detail may be clipped",
            ),
        ] {
            let label = feedback.level.label();
            let mut state = WorkspaceState::default();
            state.set_feedback(feedback);

            let text = rendered_text(80, 24, &snapshot, &state)?;
            assert!(text.contains("[READ ONLY]"));
            assert!(text.contains("refresh failed"));
            assert!(text.contains(label));
            let Some(read_only) = text.find("READ ONLY") else {
                return Err(io::Error::other("read-only guard missing"));
            };
            let Some(severity) = text.find(label) else {
                return Err(io::Error::other("severity label missing"));
            };
            assert!(read_only < severity);
        }
        Ok(())
    }

    #[test]
    fn sixty_column_footer_keeps_read_only_and_every_severity_label_visible()
    -> Result<(), io::Error> {
        let mut snapshot = snapshot();
        snapshot.daemon = DaemonConnectivity::Offline;
        snapshot.read_only_reason = Some(
            "refresh failed after the daemon returned an invalid projection; controls remain disabled until a valid refresh"
                .to_owned(),
        );
        for feedback in [
            ActionFeedback::info("selection remains local until connectivity recovers"),
            ActionFeedback::warning("draft retained because dispatch was rejected"),
            ActionFeedback::error("durable acceptance is unknown after transport failure"),
        ] {
            let label = feedback.level.label();
            let mut state = WorkspaceState::default();
            state.set_feedback(feedback);
            let text = rendered_text(60, 20, &snapshot, &state)?;

            assert!(text.contains("[READ ONLY]"));
            assert!(text.contains(label));
            assert!(text.contains("refresh failed"));
        }
        Ok(())
    }

    #[test]
    fn medium_layout_uses_inspector_overlay() -> Result<(), io::Error> {
        let snapshot = snapshot();
        let mut state = WorkspaceState::default();
        let initial = rendered_text(100, 30, &snapshot, &state)?;
        assert!(!initial.contains("INSPECTOR"));
        state.handle_key(
            KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL),
            &snapshot,
            Rect::new(0, 0, 100, 30),
        );
        let overview = rendered_text(100, 30, &snapshot, &state)?;
        assert!(overview.contains("ORCHESTRATION OVERVIEW"));
        Ok(())
    }

    #[test]
    fn medium_task_enter_renders_the_real_inspector_overlay() -> Result<(), io::Error> {
        let snapshot = snapshot();
        let mut state = WorkspaceState::default();
        state.select_task(Some("task-03".to_owned()));
        state.reconcile_snapshot(&snapshot);
        state.set_focus(FocusPane::Tasks);
        state.handle_key(
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            &snapshot,
            Rect::new(0, 0, 80, 24),
        );

        let text = rendered_text(80, 24, &snapshot, &state)?;
        assert!(text.contains("INSPECTOR"));
        assert!(text.contains("task-03"));
        assert!(text.contains("premium/high"));
        Ok(())
    }

    #[test]
    fn task_switcher_keeps_task_one_hundred_visible() -> Result<(), io::Error> {
        let mut snapshot = snapshot();
        snapshot.tasks = (1..=100)
            .map(|number| TaskSummary {
                task_id: format!("task-{number:03}"),
                title: format!("Task {number}"),
                state: "running".to_owned(),
                state_symbol: "*".to_owned(),
                dependency_status: "ready".to_owned(),
                needs_attention: false,
                primary_control: Some(crate::chat::TaskPrimaryControl::Pause),
            })
            .collect();
        let mut state = WorkspaceState::default();
        state.handle_key(
            KeyEvent::new(KeyCode::Char('p'), KeyModifiers::CONTROL),
            &snapshot,
            Rect::new(0, 0, 80, 24),
        );
        state.handle_key(
            KeyEvent::new(KeyCode::End, KeyModifiers::NONE),
            &snapshot,
            Rect::new(0, 0, 80, 24),
        );

        let text = rendered_text(80, 24, &snapshot, &state)?;
        assert!(text.contains("> 100: * Task 100"));
        Ok(())
    }

    #[test]
    fn task_panel_keeps_the_selected_task_one_hundred_marked_and_visible() -> Result<(), io::Error>
    {
        let mut snapshot = snapshot();
        snapshot.tasks = (1..=100)
            .map(|number| TaskSummary {
                task_id: format!("task-{number:03}"),
                title: format!("Task {number}"),
                state: "running".to_owned(),
                state_symbol: "*".to_owned(),
                dependency_status: "ready".to_owned(),
                needs_attention: false,
                primary_control: Some(crate::chat::TaskPrimaryControl::Pause),
            })
            .collect();
        snapshot.inspector = None;
        let mut state = WorkspaceState::default();
        state.select_task(Some("task-100".to_owned()));
        state.reconcile_snapshot(&snapshot);

        let text = rendered_text(80, 24, &snapshot, &state)?;
        assert!(text.contains("> * running Task 100"));
        Ok(())
    }

    #[test]
    fn target_picker_keeps_task_one_hundred_marked_and_visible() -> Result<(), io::Error> {
        let mut snapshot = snapshot();
        snapshot.tasks = (1..=100)
            .map(|number| TaskSummary {
                task_id: format!("task-{number:03}"),
                title: format!("Task {number}"),
                state: "running".to_owned(),
                state_symbol: "*".to_owned(),
                dependency_status: "ready".to_owned(),
                needs_attention: false,
                primary_control: Some(crate::chat::TaskPrimaryControl::Pause),
            })
            .collect();
        let mut state = WorkspaceState::default();
        state.handle_key(
            KeyEvent::new(KeyCode::Char('t'), KeyModifiers::CONTROL),
            &snapshot,
            Rect::new(0, 0, 80, 24),
        );
        state.handle_key(
            KeyEvent::new(KeyCode::End, KeyModifiers::NONE),
            &snapshot,
            Rect::new(0, 0, 80, 24),
        );

        let text = rendered_text(80, 24, &snapshot, &state)?;
        assert!(text.contains("> 100: task-100"));
        Ok(())
    }

    #[test]
    fn empty_workspace_panes_offer_actionable_next_steps() -> Result<(), io::Error> {
        let mut snapshot = snapshot();
        snapshot.tasks.clear();
        snapshot.messages.clear();
        snapshot.attention.clear();
        snapshot.inspector = None;

        let text = rendered_text(110, 30, &snapshot, &WorkspaceState::default())?;
        assert!(text.contains("No tasks; type a goal"));
        assert!(text.contains("No messages; type a goal below and press Enter"));
        assert!(text.contains("No task; select one"));

        let mut switcher = WorkspaceState::default();
        switcher.handle_key(
            KeyEvent::new(KeyCode::Char('p'), KeyModifiers::CONTROL),
            &snapshot,
            Rect::new(0, 0, 110, 30),
        );
        let switcher_text = rendered_text(110, 30, &snapshot, &switcher)?;
        assert!(switcher_text.contains("No tasks yet; send a goal in Composer"));
        Ok(())
    }

    #[test]
    fn medium_inspector_never_renders_details_for_a_previous_selection() -> Result<(), io::Error> {
        let mut snapshot = snapshot();
        snapshot.tasks[0].task_id = "task-a".to_owned();
        snapshot.tasks.push(TaskSummary {
            task_id: "task-b".to_owned(),
            title: "fresh task B".to_owned(),
            state: "running".to_owned(),
            state_symbol: "*".to_owned(),
            dependency_status: "ready".to_owned(),
            needs_attention: false,
            primary_control: Some(crate::chat::TaskPrimaryControl::Pause),
        });
        let Some(inspector) = snapshot.inspector.as_mut() else {
            return Err(io::Error::other("fixture inspector missing"));
        };
        inspector.task_id = "task-a".to_owned();
        inspector.state = "STALE-A-DETAIL".to_owned();

        let mut state = WorkspaceState::default();
        state.select_task(Some("task-b".to_owned()));
        state.reconcile_snapshot(&snapshot);
        state.set_focus(FocusPane::Tasks);
        state.handle_key(
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            &snapshot,
            Rect::new(0, 0, 80, 24),
        );

        let text = rendered_text(80, 24, &snapshot, &state)?;
        assert!(text.contains("Inspector details for task-b are loading or unavailable"));
        assert!(!text.contains("STALE-A-DETAIL"));
        Ok(())
    }

    #[test]
    fn wide_inline_inspector_never_renders_details_for_a_previous_selection()
    -> Result<(), io::Error> {
        let mut snapshot = snapshot();
        snapshot.tasks[0].task_id = "task-a".to_owned();
        snapshot.tasks.push(TaskSummary {
            task_id: "task-b".to_owned(),
            title: "fresh task B".to_owned(),
            state: "running".to_owned(),
            state_symbol: "*".to_owned(),
            dependency_status: "ready".to_owned(),
            needs_attention: false,
            primary_control: Some(crate::chat::TaskPrimaryControl::Pause),
        });
        let Some(inspector) = snapshot.inspector.as_mut() else {
            return Err(io::Error::other("fixture inspector missing"));
        };
        inspector.task_id = "task-a".to_owned();
        inspector.state = "STALE-A-DETAIL".to_owned();
        let mut state = WorkspaceState::default();
        state.select_task(Some("task-b".to_owned()));
        state.reconcile_snapshot(&snapshot);

        let text = rendered_text(110, 30, &snapshot, &state)?;

        assert!(text.contains("task-b"));
        assert!(text.contains("loading or"));
        assert!(text.contains("unavailable"));
        assert!(!text.contains("STALE-A-DETAIL"));
        Ok(())
    }

    #[test]
    fn narrow_read_only_inline_inspector_never_renders_previous_selection_details()
    -> Result<(), io::Error> {
        let mut snapshot = snapshot();
        snapshot.tasks[0].task_id = "task-a".to_owned();
        snapshot.tasks.push(TaskSummary {
            task_id: "task-b".to_owned(),
            title: "fresh task B".to_owned(),
            state: "running".to_owned(),
            state_symbol: "*".to_owned(),
            dependency_status: "ready".to_owned(),
            needs_attention: false,
            primary_control: Some(crate::chat::TaskPrimaryControl::Pause),
        });
        snapshot.read_only_reason = Some("projection refresh pending".to_owned());
        let Some(inspector) = snapshot.inspector.as_mut() else {
            return Err(io::Error::other("fixture inspector missing"));
        };
        inspector.task_id = "task-a".to_owned();
        inspector.state = "STALE-A-DETAIL".to_owned();
        let mut state = WorkspaceState::default();
        state.select_task(Some("task-b".to_owned()));
        state.reconcile_snapshot(&snapshot);
        state.set_focus(FocusPane::Inspector);

        let text = rendered_text(60, 20, &snapshot, &state)?;

        assert!(text.contains("Inspector details for task-b are loading or unavailable"));
        assert!(!text.contains("STALE-A-DETAIL"));
        Ok(())
    }

    #[test]
    fn narrow_and_compact_modes_degrade_safely() -> Result<(), io::Error> {
        let narrow = rendered_text(70, 24, &snapshot(), &WorkspaceState::default())?;
        assert!(narrow.contains("CONVERSATION"));
        assert!(!narrow.contains("TASK GRAPH"));

        let compact = rendered_text(59, 20, &snapshot(), &WorkspaceState::default())?;
        assert!(compact.contains("terminal 59x20; required 60x8"));
        assert!(!compact.contains("Message or /command"));
        Ok(())
    }

    #[test]
    fn thousand_message_snapshot_renders_a_bounded_tail() -> Result<(), io::Error> {
        let mut snapshot = snapshot();
        snapshot.messages = (1..=1_000)
            .map(|ordinal| TimelineEntry {
                ordinal,
                message_id: format!("message-{ordinal}"),
                role: "agent".to_owned(),
                kind: "agent_message".to_owned(),
                state: "final".to_owned(),
                content: format!("message content {ordinal}"),
                ..TimelineEntry::default()
            })
            .collect();
        snapshot.has_older_messages = true;
        let text = rendered_text(160, 40, &snapshot, &WorkspaceState::default())?;
        assert!(text.contains("earlier loaded messages are omitted from this conversation tail"));
        assert!(text.contains("earlier rendered rows are outside this visible tail"));
        assert!(text.contains("older durable messages are outside this loaded window"));
        assert!(text.contains("message content 1000"));
        assert!(!text.contains("message content 1 "));
        Ok(())
    }

    #[test]
    fn conversation_history_copy_distinguishes_loaded_clipping_from_durable_history()
    -> Result<(), io::Error> {
        for (message_count, durable_older, loaded_copy, durable_copy) in [
            (12, false, true, false),
            (1, true, false, true),
            (12, true, true, true),
            (1, false, false, false),
        ] {
            let mut snapshot = snapshot();
            snapshot.messages = (1..=message_count)
                .map(|ordinal| TimelineEntry {
                    ordinal,
                    message_id: format!("message-{ordinal}"),
                    role: "agent".to_owned(),
                    kind: "agent_message".to_owned(),
                    state: "final".to_owned(),
                    content: format!("message {ordinal}"),
                    ..TimelineEntry::default()
                })
                .collect();
            snapshot.has_older_messages = durable_older;

            let text = rendered_text(160, 40, &snapshot, &WorkspaceState::default())?;
            assert_eq!(
                text.contains("earlier rendered rows are outside this visible tail"),
                loaded_copy
            );
            assert_eq!(
                text.contains("older durable messages are outside this loaded window"),
                durable_copy
            );
            assert!(!text.contains("scroll to load"));
        }
        Ok(())
    }

    #[test]
    fn conversation_default_view_is_a_width_aware_newest_loaded_tail() -> Result<(), io::Error> {
        for (width, height) in [(60, 8), (60, 20), (80, 24), (110, 30)] {
            let mut snapshot = snapshot();
            snapshot.messages = (1..=20)
                .map(|ordinal| TimelineEntry {
                    ordinal,
                    message_id: format!("message-{ordinal}"),
                    role: "agent".to_owned(),
                    kind: "agent_message".to_owned(),
                    state: "final".to_owned(),
                    content: if ordinal == 20 {
                        format!(
                            "{} NEWEST-CONVERSATION-MARKER",
                            "wrapped newest content ".repeat(30)
                        )
                    } else {
                        format!("{} older-{ordinal}", "wrapped older content ".repeat(12))
                    },
                    ..TimelineEntry::default()
                })
                .collect();
            snapshot.has_older_messages = true;

            let text = rendered_text(width, height, &snapshot, &WorkspaceState::default())?;
            assert!(
                text.contains("newest loaded tail"),
                "missing tail label at {width}x{height}"
            );
            assert!(
                text.contains("NEWEST-CONVERSATION-MARKER"),
                "newest conversation entry hidden at {width}x{height}"
            );
            if height > 8 {
                assert!(text.contains("older durable messages"));
                assert!(text.contains("loaded"));
                assert!(text.contains("window"));
                assert!(text.contains("earlier rendered rows"));
                assert!(text.contains("visible tail"));
            }
        }
        Ok(())
    }

    #[test]
    fn conversation_message_navigation_moves_the_tail_by_message_identity() -> Result<(), io::Error>
    {
        let mut snapshot = snapshot();
        snapshot.messages = (1..=3)
            .map(|ordinal| TimelineEntry {
                ordinal,
                message_id: format!("message-{ordinal}"),
                role: "agent".to_owned(),
                kind: "agent_message".to_owned(),
                state: "final".to_owned(),
                content: format!(
                    "{} NAVIGATION-MARKER-{ordinal}",
                    "long navigable message ".repeat(30)
                ),
                ..TimelineEntry::default()
            })
            .collect();
        let mut state = WorkspaceState::default();
        state.set_focus(FocusPane::Conversation);

        let newest = rendered_text(60, 20, &snapshot, &state)?;
        assert!(newest.contains("NAVIGATION-MARKER-3"));
        state.handle_key(
            KeyEvent::new(KeyCode::Up, KeyModifiers::NONE),
            &snapshot,
            Rect::new(0, 0, 60, 20),
        );
        let older = rendered_text(60, 20, &snapshot, &state)?;
        assert!(older.contains("older loaded view; Down returns toward newest"));
        assert!(older.contains("NAVIGATION-MARKER-2"));
        assert!(!older.contains("NAVIGATION-MARKER-3"));

        state.handle_key(
            KeyEvent::new(KeyCode::Down, KeyModifiers::NONE),
            &snapshot,
            Rect::new(0, 0, 60, 20),
        );
        let returned = rendered_text(60, 20, &snapshot, &state)?;
        assert!(returned.contains("NAVIGATION-MARKER-3"));

        for _ in 0..16 {
            state.handle_key(
                KeyEvent::new(KeyCode::Up, KeyModifiers::NONE),
                &snapshot,
                Rect::new(0, 0, 60, 20),
            );
            state.handle_key(
                KeyEvent::new_with_kind(
                    KeyCode::Char('k'),
                    KeyModifiers::NONE,
                    crossterm::event::KeyEventKind::Repeat,
                ),
                &snapshot,
                Rect::new(0, 0, 60, 20),
            );
        }
        assert_eq!(state.conversation_scroll(), 2);
        let oldest = rendered_text(60, 20, &snapshot, &state)?;
        assert!(oldest.contains("NAVIGATION-MARKER-1"));
        assert!(!oldest.contains("No messages"));

        state.handle_key(
            KeyEvent::new_with_kind(
                KeyCode::Char('j'),
                KeyModifiers::NONE,
                crossterm::event::KeyEventKind::Repeat,
            ),
            &snapshot,
            Rect::new(0, 0, 60, 20),
        );
        assert_eq!(state.conversation_scroll(), 1);
        let newer = rendered_text(60, 20, &snapshot, &state)?;
        assert!(newer.contains("NAVIGATION-MARKER-2"));
        Ok(())
    }

    #[test]
    fn conversation_notices_distinguish_cap_visual_and_durable_history() -> Result<(), io::Error> {
        const CAP: &str = "earlier loaded messages are omitted from this conversation tail";
        const VISUAL: &str = "earlier rendered rows are outside this visible tail";
        const DURABLE: &str = "older durable messages are outside this loaded window";

        for (name, count, height, durable, cap, visual) in [
            ("cap-only", 101, 400, false, true, false),
            ("visual-only", 12, 40, false, false, true),
            ("both", 101, 40, false, true, true),
            ("durable-only", 1, 40, true, false, false),
            ("neither", 1, 40, false, false, false),
        ] {
            let mut snapshot = snapshot();
            snapshot.messages = (1..=count)
                .map(|ordinal| TimelineEntry {
                    ordinal,
                    message_id: format!("message-{ordinal}"),
                    role: "agent".to_owned(),
                    kind: "agent_message".to_owned(),
                    state: "final".to_owned(),
                    content: format!("message {ordinal}"),
                    ..TimelineEntry::default()
                })
                .collect();
            snapshot.has_older_messages = durable;

            let text = rendered_text(160, height, &snapshot, &WorkspaceState::default())?;
            assert_eq!(text.contains(CAP), cap, "cap mismatch for {name}");
            assert_eq!(text.contains(VISUAL), visual, "visual mismatch for {name}");
            assert_eq!(
                text.contains(DURABLE),
                durable,
                "durable mismatch for {name}"
            );
        }
        Ok(())
    }

    #[test]
    fn loaded_log_names_and_explains_its_honest_history_window() -> Result<(), io::Error> {
        let mut snapshot = snapshot();
        snapshot.messages = (1..=105)
            .map(|ordinal| TimelineEntry {
                ordinal,
                message_id: format!("message-{ordinal}"),
                role: "agent".to_owned(),
                kind: "agent_message".to_owned(),
                state: "final".to_owned(),
                content: format!("loaded message {ordinal}"),
                ..TimelineEntry::default()
            })
            .collect();
        snapshot.has_older_messages = true;
        let mut state = WorkspaceState::default();
        state.handle_key(
            KeyEvent::new(KeyCode::Char('l'), KeyModifiers::CONTROL),
            &snapshot,
            Rect::new(0, 0, 110, 30),
        );

        let text = rendered_text(110, 30, &snapshot, &state)?;
        assert!(text.contains("LOADED LOG"));
        assert!(text.contains("earlier loaded messages are omitted from this log tail"));
        assert!(text.contains("older durable messages are outside this loaded window"));
        assert!(!text.contains("FULL LOG"));
        assert!(!text.contains("scroll to load"));
        Ok(())
    }

    #[test]
    fn loaded_log_default_view_keeps_the_newest_wrapped_entry_visible() -> Result<(), io::Error> {
        for (width, height) in [(60, 8), (60, 20), (80, 24), (110, 30)] {
            let mut snapshot = snapshot();
            snapshot.messages = (1..=130)
                .map(|ordinal| TimelineEntry {
                    ordinal,
                    message_id: format!("message-{ordinal}"),
                    role: "agent".to_owned(),
                    kind: "agent_message".to_owned(),
                    state: "final".to_owned(),
                    content: if ordinal == 130 {
                        format!(
                            "{} NEWEST-LOADED-LOG-MARKER",
                            "wrapped log tail ".repeat(30)
                        )
                    } else {
                        format!("{} log-{ordinal}", "wrapped log entry ".repeat(8))
                    },
                    ..TimelineEntry::default()
                })
                .collect();
            snapshot.has_older_messages = true;
            let mut state = WorkspaceState::default();
            state.handle_key(
                KeyEvent::new(KeyCode::Char('l'), KeyModifiers::CONTROL),
                &snapshot,
                Rect::new(0, 0, width, height),
            );

            let text = rendered_text(width, height, &snapshot, &state)?;
            assert!(text.contains("LOADED LOG"));
            assert!(text.contains("newest loaded log tail"));
            assert!(
                text.contains("NEWEST-LOADED-LOG-MARKER"),
                "newest Loaded Log entry hidden at {width}x{height}"
            );
            assert!(text.contains("earlier loaded messages"));
            assert!(text.contains("log tail"));
            if height > 8 {
                assert!(text.contains("older durable messages"));
                assert!(text.contains("loaded window"));
                assert!(text.contains("earlier rendered rows"));
                assert!(text.contains("visible tail"));
            }
        }
        Ok(())
    }

    #[test]
    fn loaded_log_notices_distinguish_cap_visual_and_durable_history() -> Result<(), io::Error> {
        const CAP: &str = "earlier loaded messages are omitted from this log tail";
        const VISUAL: &str = "earlier rendered rows are outside this visible tail";
        const DURABLE: &str = "older durable messages are outside this loaded window";

        for (name, count, height, durable, cap, visual) in [
            ("cap-only", 101, 400, false, true, false),
            ("visual-only", 30, 30, false, false, true),
            ("both", 101, 30, false, true, true),
            ("durable-only", 1, 30, true, false, false),
            ("neither", 1, 30, false, false, false),
        ] {
            let mut snapshot = snapshot();
            snapshot.messages = (1..=count)
                .map(|ordinal| TimelineEntry {
                    ordinal,
                    message_id: format!("message-{ordinal}"),
                    role: "agent".to_owned(),
                    kind: "agent_message".to_owned(),
                    state: "final".to_owned(),
                    content: format!("message {ordinal}"),
                    ..TimelineEntry::default()
                })
                .collect();
            snapshot.has_older_messages = durable;
            let mut state = WorkspaceState::default();
            state.handle_key(
                KeyEvent::new(KeyCode::Char('l'), KeyModifiers::CONTROL),
                &snapshot,
                Rect::new(0, 0, 160, height),
            );

            let text = rendered_text(160, height, &snapshot, &state)?;
            assert_eq!(text.contains(CAP), cap, "cap mismatch for {name}");
            assert_eq!(text.contains(VISUAL), visual, "visual mismatch for {name}");
            assert_eq!(
                text.contains(DURABLE),
                durable,
                "durable mismatch for {name}"
            );
        }
        Ok(())
    }

    #[test]
    fn tail_panel_preserves_newest_marker_above_u16_wrapped_rows() -> Result<(), io::Error> {
        let width = 12;
        let height = 5;
        let marker = "MARK";
        let wrapped_prefix = "x".repeat((usize::from(u16::MAX) + 4) * 10);
        let content = format!("{wrapped_prefix}e\u{301}{marker}");
        let backend = TestBackend::new(width, height);
        let mut terminal = Terminal::new(backend)?;
        terminal.draw(|frame| {
            render_tail_panel(
                frame,
                frame.area(),
                " TAIL ",
                vec!["newest".to_owned()],
                vec![Line::from(content.as_str())],
                "earlier rendered rows are outside this visible tail",
            );
        })?;
        let text = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(Cell::symbol)
            .collect::<String>();
        assert!(text.contains(marker), "newest tail missing from {text:?}");
        assert!(text.contains("earlier"));
        Ok(())
    }

    #[test]
    fn bounded_tail_slices_only_at_a_grapheme_boundary() {
        let marker = "MARK";
        let content = format!("ze\u{301}{}{marker}", "x".repeat(MAX_TAIL_RENDER_UNITS - 5));
        let (bounded, clipped) =
            bound_tail_lines(vec![Line::from(content.as_str())], MAX_TAIL_RENDER_UNITS);
        let retained = bounded[0]
            .spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect::<String>();

        assert!(clipped);
        assert!(retained.starts_with("e\u{301}"));
        assert!(retained.ends_with(marker));
        assert_eq!(retained.graphemes(true).count(), MAX_TAIL_RENDER_UNITS);
    }

    #[test]
    fn help_scopes_picker_and_exact_review_navigation() -> Result<(), io::Error> {
        let snapshot = snapshot();
        let mut state = WorkspaceState::default();
        state.handle_key(
            KeyEvent::new(KeyCode::F(1), KeyModifiers::NONE),
            &snapshot,
            Rect::new(0, 0, 160, 50),
        );

        let text = rendered_text(160, 50, &snapshot, &state)?;
        assert!(text.contains("j/k tasks/pickers"));
        assert!(text.contains("Review: arrows PageUp/PageDown Home/End"));
        Ok(())
    }

    #[test]
    fn empty_loaded_log_explains_that_no_messages_are_loaded() -> Result<(), io::Error> {
        let mut snapshot = snapshot();
        snapshot.messages.clear();
        snapshot.has_older_messages = false;
        let mut state = WorkspaceState::default();
        state.handle_key(
            KeyEvent::new(KeyCode::Char('l'), KeyModifiers::CONTROL),
            &snapshot,
            Rect::new(0, 0, 110, 30),
        );

        let text = rendered_text(110, 30, &snapshot, &state)?;
        assert!(text.contains("LOADED LOG"));
        assert!(text.contains("No messages in this loaded window"));
        Ok(())
    }

    #[test]
    fn responsive_render_boundaries_change_only_at_documented_widths() -> Result<(), io::Error> {
        for (width, compact, tasks, inspector) in [
            (59, true, false, false),
            (60, false, false, false),
            (79, false, false, false),
            (80, false, true, false),
            (109, false, true, false),
            (110, false, true, true),
        ] {
            let text = rendered_text(width, 30, &snapshot(), &WorkspaceState::default())?;
            assert_eq!(text.contains("COMPACT"), compact, "compact at {width}");
            assert_eq!(text.contains("TASK GRAPH"), tasks, "tasks at {width}");
            assert_eq!(
                text.contains("INSPECTOR"),
                inspector,
                "inspector at {width}"
            );
            if !compact {
                assert!(text.contains("CONVERSATION"));
            }
        }
        Ok(())
    }

    #[test]
    fn review_footer_tracks_scroll_and_readiness_at_supported_sizes() -> Result<(), io::Error> {
        let snapshot = long_plan_snapshot();
        for (width, height) in [(60, 20), (80, 24), (110, 30)] {
            let mut state = WorkspaceState::default();
            open_approval(&mut state, &snapshot, width, height);
            let locked = rendered_text(width, height, &snapshot, &state)?;
            assert!(locked.contains("[LOCKED] review to end before y"));
            assert!(locked.contains("line 1-"));
            assert!(locked.contains("Up/Down PageUp/PageDown Home/End"));

            state.handle_key(
                KeyEvent::new(KeyCode::PageDown, KeyModifiers::NONE),
                &snapshot,
                Rect::new(0, 0, width, height),
            );
            let paged = rendered_text(width, height, &snapshot, &state)?;
            assert_ne!(
                paged, locked,
                "PageDown must move the {width}x{height} body"
            );

            state.handle_key(
                KeyEvent::new(KeyCode::End, KeyModifiers::NONE),
                &snapshot,
                Rect::new(0, 0, width, height),
            );
            let ready = rendered_text(width, height, &snapshot, &state)?;
            assert!(ready.contains("[READY] y approve exact plan"));
            assert!(ready.contains(&"a".repeat(32)));
        }
        Ok(())
    }

    #[test]
    fn every_long_plan_field_is_reachable_by_scrolling_at_supported_sizes() -> Result<(), io::Error>
    {
        let snapshot = long_plan_snapshot();
        assert_eq!(snapshot.validate(), Ok(()));
        for (width, height) in [(60, 20), (80, 24), (110, 30)] {
            let mut state = WorkspaceState::default();
            open_approval(&mut state, &snapshot, width, height);
            let corpus = scroll_through_review(width, height, &snapshot, &mut state)?;
            for expected in [
                "revision-with-a-long-identity-01",
                &"a".repeat(24),
                "Review wrapped authoritative content",
                "alpha, beta",
                "gamma",
                "external telemetry",
                "all visible rows reviewed",
                "orchestrator-tui",
                "requirement-01",
                &"b".repeat(24),
                "C:/redacted/repository/root",
                &"c".repeat(24),
                "check-one",
                "check-two",
                "exact plan approval",
                "in_scope.len: 2",
                "out_of_scope.len: 1",
                "acceptance_criteria.len: 1",
                "verification_commands.len: 1",
                "validation_checks.len: 2",
                "required_approvals.len: 1",
                "nodes.len: 8",
                "proposed_parallelism: 3",
                "top-level risk",
                "risks.len: 1",
                "repository_wide_write_scope: false",
                "repository_wide_write_scope: true",
            ] {
                assert_reachable_at_size(&corpus, expected, width, height, "plan field");
            }
            for number in 1..=8 {
                let index = number - 1;
                for expected in [
                    format!("nodes[{index}].key"),
                    format!("node-key-marker-{number:02}"),
                    format!("nodes[{index}].title"),
                    format!("node-title-marker-{number:02}"),
                    format!("nodes[{index}].objective"),
                    format!("node-objective-marker-{number:02}-unique"),
                    format!("nodes[{index}].constraints.len: 2"),
                    format!("nodes[{index}].constraints[0]"),
                    format!("nodes[{index}].constraints[1]"),
                    format!("node-constraint-alpha-marker-{number:02}"),
                    format!("node-constraint-omega-marker-{number:02}"),
                    format!("nodes[{index}].acceptance_criteria.len: 1"),
                    format!("nodes[{index}].acceptance_criteria[0]"),
                    format!("node-acceptance-marker-{number:02}"),
                    format!("nodes[{index}].provider"),
                    format!("node-provider-marker-{number:02}"),
                    format!("nodes[{index}].profile"),
                    format!("node-profile-marker-{number:02}"),
                    format!("nodes[{index}].write_scopes.len: 1"),
                    format!("nodes[{index}].write_scopes[0]"),
                    format!("node-write-scope-marker-{number:02}"),
                    format!(
                        "nodes[{index}].repository_wide_write_scope: {}",
                        number % 2 == 0
                    ),
                    format!("nodes[{index}].risks.len: 1"),
                    format!("nodes[{index}].risks[0]"),
                    format!("node-risk-marker-{number:02}"),
                    format!("nodes[{index}].parallel_safety"),
                    format!("node-parallel-safety-marker-{number:02}"),
                ] {
                    assert_reachable_at_size(&corpus, &expected, width, height, "plan node field");
                }
                assert_dependency_reachable(&corpus, index, number, width, height);
            }
        }
        Ok(())
    }

    #[test]
    fn every_integration_source_and_blocker_is_reachable_at_supported_sizes()
    -> Result<(), io::Error> {
        let snapshot = long_blocked_integration_snapshot();
        for (width, height) in [(60, 20), (80, 24), (110, 30)] {
            let mut state = WorkspaceState::default();
            open_approval(&mut state, &snapshot, width, height);
            let corpus = scroll_through_review(width, height, &snapshot, &mut state)?;
            for expected in [
                "blocked-batch-reachability",
                &"c".repeat(24),
                &"d".repeat(24),
                ".colay/integration/reachability",
                "blocker-path-overlap-unique",
                "blocker-verification-unique",
                "approvable: false",
                "resolution_available: true",
                "[BLOCKED] /resolve available",
            ] {
                assert!(
                    corpus.contains(expected),
                    "missing reachable integration field `{expected}` at {width}x{height}"
                );
            }
            for number in 1..=6 {
                for expected in [
                    format!("source-task-{number}"),
                    format!("source-checkpoint-{number}"),
                    format!("source-verification-{number}"),
                    format!("src/reachable-{number}-alpha.rs"),
                    format!("src/reachable-{number}-omega.rs"),
                    format!("{number}").repeat(24),
                ] {
                    assert!(
                        corpus.contains(&expected),
                        "missing reachable integration source `{expected}` at {width}x{height}"
                    );
                }
            }
        }
        Ok(())
    }

    #[test]
    fn minimum_geometry_keeps_three_footer_rows_visible_and_locked() -> Result<(), io::Error> {
        let snapshot = long_plan_snapshot();
        let mut state = WorkspaceState::default();
        open_approval(&mut state, &snapshot, 60, 8);
        let text = rendered_text(60, 8, &snapshot, &state)?;
        assert!(text.contains("[LOCKED] no visible review body"));
        assert!(text.contains("line 0/"));
        assert!(text.contains("Home/End"));
        Ok(())
    }

    #[test]
    fn blocked_integration_shows_sources_blockers_and_only_available_resolution()
    -> Result<(), io::Error> {
        let mut snapshot = snapshot();
        snapshot.integration_approval = Some(IntegrationApprovalCard {
            batch_id: "blocked-batch".to_owned(),
            preview_hash: "c".repeat(64),
            base_revision: "d".repeat(40),
            destination: ".colay/integration/blocked-batch".to_owned(),
            sources: vec![IntegrationSourceSummary {
                task_id: "task-03".to_owned(),
                checkpoint_id: "checkpoint-03".to_owned(),
                verification_id: "verification-03".to_owned(),
                diff_sha256: "e".repeat(64),
                changed_files: vec!["src/auth,shared.rs".to_owned()],
            }],
            blockers: vec!["path overlap: src/auth,shared.rs".to_owned()],
            approvable: false,
            resolution_available: true,
        });
        let mut state = WorkspaceState::default();
        open_approval(&mut state, &snapshot, 80, 24);
        let text = rendered_text(80, 24, &snapshot, &state)?;
        for expected in [
            "blocked-batch",
            "task-03",
            "checkpoint-03",
            "verification-03",
            "src/auth,shared.rs",
            "path overlap: src/auth,shared.rs",
            "[BLOCKED] /resolve available",
        ] {
            assert!(text.contains(expected), "missing `{expected}`");
        }
        assert!(!text.contains("[READY]"));

        if let Some(card) = snapshot.integration_approval.as_mut() {
            card.resolution_available = false;
        }
        let mut no_resolution = WorkspaceState::default();
        open_approval(&mut no_resolution, &snapshot, 80, 24);
        let text = rendered_text(80, 24, &snapshot, &no_resolution)?;
        assert!(!text.contains("/resolve"));
        assert!(text.contains("[BLOCKED] source remediation required"));
        Ok(())
    }

    #[test]
    fn cancel_confirmation_renders_the_captured_task_identity() -> Result<(), io::Error> {
        let snapshot = snapshot();
        let mut state = WorkspaceState::default();
        state.select_task(Some("task-03".to_owned()));
        state.set_composer("/cancel");
        state.handle_key(
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            &snapshot,
            Rect::new(0, 0, 80, 24),
        );
        let text = rendered_text(80, 24, &snapshot, &state)?;
        assert!(text.contains("CANCEL EXACT TASK"));
        assert!(text.contains("task-03"));
        assert!(text.contains("y cancel exact task"));
        Ok(())
    }

    #[test]
    fn clipped_cancel_identity_renders_locked_resize_guidance() -> Result<(), io::Error> {
        let task_id = "123e4567-e89b-12d3-a456-426614174000";
        let mut snapshot = snapshot();
        snapshot.tasks[0].task_id = task_id.to_owned();
        let mut state = WorkspaceState::default();
        state.select_task(Some(task_id.to_owned()));
        state.set_composer("/cancel");
        state.handle_key(
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            &snapshot,
            Rect::new(0, 0, 80, 24),
        );

        let minimum = rendered_text(60, 8, &snapshot, &state)?;
        assert!(minimum.contains("[LOCKED]"));
        assert!(minimum.contains("resize"));
        assert!(!minimum.contains("[READY] y cancel exact task"));

        for (width, height) in [(59, 24), (60, 7)] {
            let too_small = rendered_text(width, height, &snapshot, &state)?;
            assert!(
                too_small.contains("[LOCKED]"),
                "cancel appeared ready at {width}x{height}"
            );
            assert!(too_small.contains("resize"));
            assert!(too_small.contains("n/Esc close without cancelling"));
            assert!(!too_small.contains("[READY] y cancel exact task"));
        }

        for (width, height) in [(60, 20), (80, 24)] {
            let roomy = rendered_text(width, height, &snapshot, &state)?;
            assert!(roomy.contains(task_id));
            assert!(roomy.contains("[READY] y cancel exact task"));
        }
        Ok(())
    }

    #[test]
    fn compact_cancel_keeps_dirty_draft_quit_warning_visible() -> Result<(), io::Error> {
        let snapshot = snapshot();
        for (width, height) in [(38, 3), (59, 7), (60, 7)] {
            let area = Rect::new(0, 0, width, height);
            let mut state = WorkspaceState::default();
            state.select_task(Some("task-03".to_owned()));
            state.set_composer("/cancel");
            state.handle_key(
                KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
                &snapshot,
                Rect::new(0, 0, 80, 24),
            );
            let UiEffect::Feedback(feedback) = state.handle_key(
                KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
                &snapshot,
                area,
            ) else {
                return Err(io::Error::other(format!(
                    "first Ctrl+C did not arm confirmation at {width}x{height}"
                )));
            };
            state.set_feedback(feedback);

            let rendered = rendered_text(width, height, &snapshot, &state)?;
            assert!(
                rendered.contains(DIRTY_DRAFT_QUIT_SHORT_WARNING),
                "quit warning was hidden at {width}x{height}: {rendered}"
            );
            if height >= 7 {
                assert!(rendered.contains("[LOCKED]"));
                assert!(rendered.contains("n/Esc close without cancelling"));
            }
        }
        Ok(())
    }

    #[test]
    fn read_only_footer_keeps_the_dirty_draft_quit_instruction_visible() -> Result<(), io::Error> {
        let mut snapshot = snapshot();
        snapshot.read_only_reason =
            Some("refresh failed after the repository daemon pipe closed unexpectedly".to_owned());
        let area = Rect::new(0, 0, 60, 20);
        let mut state = WorkspaceState::default();
        state.set_composer("preserve this read-only draft");
        let UiEffect::Feedback(feedback) = state.handle_key(
            KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
            &snapshot,
            area,
        ) else {
            return Err(io::Error::other(
                "first Ctrl+C did not arm read-only draft confirmation",
            ));
        };
        state.set_feedback(feedback);

        let rendered = rendered_text(60, 20, &snapshot, &state)?;
        assert!(rendered.contains("[READ ONLY]"));
        assert!(rendered.contains("Ctrl+C again"));
        assert!(rendered.contains("discard draft"));
        Ok(())
    }

    #[test]
    fn approval_overlay_renders_all_authoritative_plan_fields() -> Result<(), io::Error> {
        let mut snapshot = snapshot();
        snapshot.plan_approval = Some(PlanApprovalCard {
            revision_id: "revision-01".to_owned(),
            proposal_hash: "a".repeat(64),
            objective: "Implement conversation-first approval".to_owned(),
            in_scope: vec!["chat approval".to_owned()],
            out_of_scope: vec!["automatic merge".to_owned()],
            acceptance_criteria: vec!["tests pass".to_owned()],
            verification_commands: vec!["cargo [\"test\"]".to_owned()],
            nodes: vec![PlanNodeSummary {
                key: "ui".to_owned(),
                title: "Chat UI".to_owned(),
                objective: "Implement approval overlay".to_owned(),
                dependencies: vec!["domain".to_owned()],
                constraints: vec!["local only".to_owned()],
                acceptance_criteria: vec!["tests pass".to_owned()],
                provider: "codex".to_owned(),
                profile: "standard".to_owned(),
                write_scopes: vec!["crates/orchestrator-tui".to_owned()],
                repository_wide_write_scope: false,
                risks: vec!["concurrency".to_owned()],
                parallel_safety: "after domain".to_owned(),
            }],
            proposed_parallelism: 2,
            risks: vec!["concurrency".to_owned()],
            requirement_revision_id: Some("requirement-01".to_owned()),
            validation_hash: Some("b".repeat(64)),
            git_root_redacted: Some("C:/repo".to_owned()),
            base_commit: Some("c".repeat(40)),
            validation_checks: vec!["git_ready".to_owned()],
            required_approvals: vec!["exact validated graph approval".to_owned()],
        });
        let mut state = WorkspaceState::default();
        state.set_focus(FocusPane::Composer);
        state.set_composer("/approve");
        state.handle_key(
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            &snapshot,
            Rect::new(0, 0, 160, 50),
        );
        let text = rendered_text(160, 50, &snapshot, &state)?;
        let proposal_hash = "a".repeat(64);
        for expected in [
            "APPROVE EXACT TASK GRAPH",
            "revision-01",
            proposal_hash.as_str(),
            "[LOCKED] review to end before y",
        ] {
            assert!(text.contains(expected), "missing rendered `{expected}`");
        }
        let Some(plan) = snapshot.plan_approval.as_ref() else {
            return Err(io::Error::other("plan fixture missing"));
        };
        let document = plan_document(plan);
        let exact_lines = document
            .identity
            .iter()
            .chain(&document.body)
            .map(String::as_str)
            .collect::<Vec<_>>();
        for expected in [
            "revision-01",
            proposal_hash.as_str(),
            "requirement-01",
            "git_ready",
            "proposed_parallelism: 2",
            "nodes[0].key [2]: ui",
            "nodes[0].title [7]: Chat UI",
            "nodes[0].objective",
            "nodes[0].dependencies[0] [6]: domain",
            "nodes[0].constraints[0] [10]: local only",
            "nodes[0].acceptance_criteria[0] [10]: tests pass",
            "nodes[0].provider [5]: codex",
            "nodes[0].profile [8]: standard",
            "crates/orchestrator-tui",
            "nodes[0].repository_wide_write_scope: false",
            "nodes[0].risks[0] [11]: concurrency",
            "nodes[0].parallel_safety [12]: after domain",
            "in_scope.len: 1",
            "out_of_scope.len: 1",
            "acceptance_criteria.len: 1",
            "verification_commands.len: 1",
            "validation_checks.len: 1",
            "required_approvals.len: 1",
            "risks.len: 1",
        ] {
            assert!(
                exact_lines.iter().any(|line| line.contains(expected)),
                "missing exact document field `{expected}`"
            );
        }
        Ok(())
    }

    #[test]
    fn integration_overlay_renders_exact_sources_and_destination() -> Result<(), io::Error> {
        let mut snapshot = snapshot();
        snapshot.integration_approval = Some(IntegrationApprovalCard {
            batch_id: "batch-01".to_owned(),
            preview_hash: "c".repeat(64),
            base_revision: "d".repeat(40),
            destination: ".colay/integration/batch-01".to_owned(),
            sources: vec![IntegrationSourceSummary {
                task_id: "task-03".to_owned(),
                checkpoint_id: "checkpoint-03".to_owned(),
                verification_id: "verification-03".to_owned(),
                diff_sha256: "e".repeat(64),
                changed_files: vec!["src/auth.rs".to_owned()],
            }],
            blockers: Vec::new(),
            approvable: true,
            resolution_available: false,
        });
        let mut state = WorkspaceState::default();
        state.set_focus(FocusPane::Composer);
        state.set_composer("/approve");
        state.handle_key(
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            &snapshot,
            Rect::new(0, 0, 160, 50),
        );
        let text = rendered_text(160, 50, &snapshot, &state)?;
        for expected in [
            "APPROVE EXACT INTEGRATION PREVIEW",
            "batch-01",
            ".colay/integration/batch-01",
            "checkpoint-03",
            "verification-03",
            "src/auth.rs",
            &"c".repeat(64),
            &"e".repeat(64),
            "approvable: true",
            "resolution_available: false",
        ] {
            assert!(text.contains(expected), "missing `{expected}`");
        }
        Ok(())
    }

    #[test]
    fn composer_test_backend_shows_visible_tokens_without_changing_the_raw_draft()
    -> Result<(), Box<dyn std::error::Error>> {
        let snapshot = snapshot();
        let raw = "\u{d55c}\u{ae00}\u{1f642}\u{202e}\u{2066}\u{1b}]52;c;secret\u{7}";
        let mut state = WorkspaceState::default();
        state.set_composer(raw);

        let text = rendered_text(160, 50, &snapshot, &state)?;

        assert!(
            text.contains("[U+202E][U+2066][U+001B]]52;c;secret[U+0007]"),
            "{text}"
        );
        assert!(text.contains('\u{d55c}'));
        assert!(text.contains('\u{1f642}'));
        assert!(!text.contains('\u{202e}'));
        assert!(!text.contains('\u{2066}'));
        assert!(!text.contains('\u{7}'));
        assert_eq!(state.composer(), raw);
        Ok(())
    }

    #[test]
    fn sanitized_workspace_reaches_test_and_crossterm_backends_without_attacker_bytes()
    -> Result<(), Box<dyn std::error::Error>> {
        let hostile = "\u{d55c}\u{ae00}\u{1f642}\u{1b}]52;c;secret\u{7}\u{9b}[31m\u{202e}\u{202d}\u{2066}\u{2067}\u{2068}\u{2069}\u{206a}\u{206b}\u{206c}\u{206d}\u{206e}\u{206f}";
        let visible_prefix = "[U+001B]]52;c;secret[U+0007][U+009B][31m[U+202E][U+202D]";
        let directional_tokens = [
            "[U+2066]", "[U+2067]", "[U+2068]", "[U+2069]", "[U+206A]", "[U+206B]", "[U+206C]",
            "[U+206D]", "[U+206E]", "[U+206F]",
        ];
        let mut snapshot = snapshot();
        snapshot.messages[0].content = hostile.to_owned();
        snapshot.sanitize_terminal_text();
        let mut state = WorkspaceState::default();
        state.set_focus(FocusPane::Conversation);

        let rendered = rendered_text(400, 50, &snapshot, &state)?;
        assert!(rendered.contains(visible_prefix), "{rendered}");
        for token in directional_tokens {
            assert!(rendered.contains(token), "missing {token}: {rendered}");
        }
        assert!(rendered.contains('\u{d55c}'));
        assert!(rendered.contains('\u{1f642}'));
        for character in [
            '\u{7}', '\u{9b}', '\u{202e}', '\u{202d}', '\u{2066}', '\u{2069}', '\u{206a}',
            '\u{206b}', '\u{206c}', '\u{206d}', '\u{206e}', '\u{206f}',
        ] {
            assert!(!rendered.contains(character));
        }

        let mut backend_bytes = Vec::new();
        {
            let backend = CrosstermBackend::new(&mut backend_bytes);
            let mut terminal = Terminal::with_options(
                backend,
                TerminalOptions {
                    viewport: Viewport::Fixed(Rect::new(0, 0, 400, 50)),
                },
            )?;
            terminal.draw(|frame| render_workspace(frame, &snapshot, &state))?;
        }
        let backend_text = String::from_utf8_lossy(&backend_bytes);
        assert!(backend_text.contains(visible_prefix), "{backend_text}");
        for token in directional_tokens {
            assert!(
                backend_text.contains(token),
                "missing {token}: {backend_text}"
            );
        }
        assert!(!backend_bytes.windows(5).any(|window| window == b"\x1b]52;"));
        assert!(!backend_bytes.contains(&b'\x07'));
        for forbidden in [
            '\u{9b}', '\u{202e}', '\u{202d}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
            '\u{206a}', '\u{206b}', '\u{206c}', '\u{206d}', '\u{206e}', '\u{206f}',
        ] {
            let mut encoded = [0; 4];
            let bytes = forbidden.encode_utf8(&mut encoded).as_bytes();
            assert!(
                !backend_bytes
                    .windows(bytes.len())
                    .any(|window| window == bytes)
            );
        }
        Ok(())
    }
}
