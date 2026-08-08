use ratatui::{
    layout::Rect,
    text::Line,
    widgets::{Paragraph, Wrap},
};

use crate::chat::{IntegrationApprovalCard, PlanApprovalCard};

const HORIZONTAL_MARGIN: u16 = 2;
const VERTICAL_MARGIN: u16 = 1;
const FOOTER_HEIGHT: u16 = 3;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OverlayDocument {
    pub title: &'static str,
    pub identity: Vec<String>,
    pub body: Vec<String>,
    pub approvable: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReviewLayoutKey {
    pub authority: Vec<String>,
    pub document: Vec<String>,
    pub body_width: u16,
    pub body_height: u16,
    pub total_visual_lines: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ModalGeometry {
    pub modal: Rect,
    pub identity: Rect,
    pub body: Rect,
    pub body_inner: Rect,
    pub footer: Rect,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ReviewMetrics {
    pub total_visual_lines: usize,
    pub max_scroll: usize,
    pub safe_scroll: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CancelMetrics {
    pub identity_visual_lines: usize,
    pub footer_visual_lines: usize,
    pub fully_visible: bool,
}

#[must_use]
pub fn modal_geometry(area: Rect, document: &OverlayDocument) -> ModalGeometry {
    let modal = inset(area, HORIZONTAL_MARGIN, VERTICAL_MARGIN);
    let footer_height = modal.height.min(FOOTER_HEIGHT);
    let content_height = modal.height.saturating_sub(footer_height);
    let identity_width = modal.width.saturating_sub(2);
    let identity_lines = visual_line_count(&document.identity, identity_width);
    let desired_identity_height = u16::try_from(identity_lines)
        .unwrap_or(u16::MAX)
        .saturating_add(2);
    let identity_height = desired_identity_height.min(content_height);
    let body_height = content_height.saturating_sub(identity_height);

    let identity = Rect::new(modal.x, modal.y, modal.width, identity_height);
    let body = Rect::new(
        modal.x,
        modal.y.saturating_add(identity_height),
        modal.width,
        body_height,
    );
    let footer = Rect::new(
        modal.x,
        body.y.saturating_add(body.height),
        modal.width,
        footer_height,
    );
    ModalGeometry {
        modal,
        identity,
        body,
        body_inner: bordered_inner(body),
        footer,
    }
}

#[must_use]
pub fn review_metrics(document: &OverlayDocument, geometry: ModalGeometry) -> ReviewMetrics {
    let total_visual_lines = visual_line_count(&document.body, geometry.body_inner.width);
    let max_scroll = total_visual_lines.saturating_sub(usize::from(geometry.body_inner.height));
    let safe_scroll = geometry.body_inner.width > 0
        && geometry.body_inner.height > 0
        && total_visual_lines > 0
        && u16::try_from(total_visual_lines).is_ok()
        && u16::try_from(max_scroll).is_ok();
    ReviewMetrics {
        total_visual_lines,
        max_scroll,
        safe_scroll,
    }
}

#[must_use]
pub fn plan_document(plan: &PlanApprovalCard) -> OverlayDocument {
    let identity = vec![
        field("revision_id", &plan.revision_id),
        field("proposal_hash", &plan.proposal_hash),
    ];
    let mut body = Vec::new();
    push_field(&mut body, "objective", &plan.objective);
    push_list(&mut body, "in_scope", &plan.in_scope);
    push_list(&mut body, "out_of_scope", &plan.out_of_scope);
    push_list(&mut body, "acceptance_criteria", &plan.acceptance_criteria);
    push_list(
        &mut body,
        "verification_commands",
        &plan.verification_commands,
    );
    push_option(
        &mut body,
        "requirement_revision_id",
        plan.requirement_revision_id.as_deref(),
    );
    push_option(
        &mut body,
        "validation_hash",
        plan.validation_hash.as_deref(),
    );
    push_option(
        &mut body,
        "git_root_redacted",
        plan.git_root_redacted.as_deref(),
    );
    push_option(&mut body, "base_commit", plan.base_commit.as_deref());
    push_list(&mut body, "validation_checks", &plan.validation_checks);
    push_list(&mut body, "required_approvals", &plan.required_approvals);
    push_usize(&mut body, "nodes.len", plan.nodes.len());
    for (index, node) in plan.nodes.iter().enumerate() {
        let prefix = format!("nodes[{index}]");
        push_field(&mut body, &format!("{prefix}.key"), &node.key);
        push_field(&mut body, &format!("{prefix}.title"), &node.title);
        push_field(&mut body, &format!("{prefix}.objective"), &node.objective);
        push_list(
            &mut body,
            &format!("{prefix}.dependencies"),
            &node.dependencies,
        );
        push_list(
            &mut body,
            &format!("{prefix}.constraints"),
            &node.constraints,
        );
        push_list(
            &mut body,
            &format!("{prefix}.acceptance_criteria"),
            &node.acceptance_criteria,
        );
        push_field(&mut body, &format!("{prefix}.provider"), &node.provider);
        push_field(&mut body, &format!("{prefix}.profile"), &node.profile);
        push_list(
            &mut body,
            &format!("{prefix}.write_scopes"),
            &node.write_scopes,
        );
        push_bool(
            &mut body,
            &format!("{prefix}.repository_wide_write_scope"),
            node.repository_wide_write_scope,
        );
        push_list(&mut body, &format!("{prefix}.risks"), &node.risks);
        push_field(
            &mut body,
            &format!("{prefix}.parallel_safety"),
            &node.parallel_safety,
        );
    }
    push_usize(&mut body, "proposed_parallelism", plan.proposed_parallelism);
    push_list(&mut body, "risks", &plan.risks);
    OverlayDocument {
        title: " APPROVE EXACT TASK GRAPH? ",
        identity,
        body,
        approvable: true,
    }
}

#[must_use]
pub fn integration_document(card: &IntegrationApprovalCard) -> OverlayDocument {
    let identity = vec![
        field("batch_id", &card.batch_id),
        field("preview_hash", &card.preview_hash),
    ];
    let mut body = Vec::new();
    push_field(&mut body, "base_revision", &card.base_revision);
    push_field(&mut body, "destination", &card.destination);
    push_usize(&mut body, "sources.len", card.sources.len());
    for (index, source) in card.sources.iter().enumerate() {
        let prefix = format!("sources[{index}]");
        push_field(&mut body, &format!("{prefix}.task_id"), &source.task_id);
        push_field(
            &mut body,
            &format!("{prefix}.checkpoint_id"),
            &source.checkpoint_id,
        );
        push_field(
            &mut body,
            &format!("{prefix}.verification_id"),
            &source.verification_id,
        );
        push_field(
            &mut body,
            &format!("{prefix}.diff_sha256"),
            &source.diff_sha256,
        );
        push_list(
            &mut body,
            &format!("{prefix}.changed_files"),
            &source.changed_files,
        );
    }
    push_list(&mut body, "blockers", &card.blockers);
    push_bool(&mut body, "approvable", card.approvable);
    push_bool(&mut body, "resolution_available", card.resolution_available);
    OverlayDocument {
        title: if card.approvable {
            " APPROVE EXACT INTEGRATION PREVIEW? "
        } else {
            " BLOCKED INTEGRATION REVIEW "
        },
        identity,
        body,
        approvable: card.approvable,
    }
}

#[must_use]
pub fn cancel_document(task_id: &str) -> OverlayDocument {
    OverlayDocument {
        title: " CANCEL EXACT TASK? ",
        identity: vec![field("captured_task_id", task_id)],
        body: vec![
            "[READY] y cancel exact task".to_owned(),
            "n/Esc close without cancelling".to_owned(),
            "captured identity and action are fully visible".to_owned(),
        ],
        approvable: true,
    }
}

#[must_use]
pub fn cancel_metrics(document: &OverlayDocument, geometry: ModalGeometry) -> CancelMetrics {
    let identity_inner = bordered_inner(geometry.identity);
    let identity_visual_lines = visual_line_count(&document.identity, identity_inner.width);
    let footer_visual_lines = visual_line_count(&document.body, geometry.footer.width);
    let fully_visible = identity_inner.width > 0
        && identity_inner.height > 0
        && identity_visual_lines > 0
        && identity_visual_lines <= usize::from(identity_inner.height)
        && geometry.footer.width > 0
        && geometry.footer.height == FOOTER_HEIGHT
        && footer_visual_lines <= usize::from(geometry.footer.height);
    CancelMetrics {
        identity_visual_lines,
        footer_visual_lines,
        fully_visible,
    }
}

#[must_use]
pub(crate) fn plan_authority(plan: &PlanApprovalCard) -> Vec<String> {
    vec![
        "revision_id".to_owned(),
        plan.revision_id.clone(),
        "proposal_hash".to_owned(),
        plan.proposal_hash.clone(),
    ]
}

#[must_use]
pub(crate) fn integration_authority(card: &IntegrationApprovalCard) -> Vec<String> {
    vec![
        "batch_id".to_owned(),
        card.batch_id.clone(),
        "preview_hash".to_owned(),
        card.preview_hash.clone(),
    ]
}

#[must_use]
pub(crate) fn layout_key(
    authority: Vec<String>,
    document: &OverlayDocument,
    geometry: ModalGeometry,
    metrics: ReviewMetrics,
) -> ReviewLayoutKey {
    let mut exact_document = Vec::with_capacity(
        document
            .identity
            .len()
            .saturating_add(document.body.len())
            .saturating_add(6),
    );
    exact_document.push("title".to_owned());
    exact_document.push(document.title.to_owned());
    exact_document.push("identity.begin".to_owned());
    exact_document.extend(document.identity.iter().cloned());
    exact_document.push("identity.end/body.begin".to_owned());
    exact_document.extend(document.body.iter().cloned());
    exact_document.push("body.end/approvable".to_owned());
    exact_document.push(document.approvable.to_string());
    ReviewLayoutKey {
        authority,
        document: exact_document,
        body_width: geometry.body_inner.width,
        body_height: geometry.body_inner.height,
        total_visual_lines: metrics.total_visual_lines,
    }
}

fn push_field(lines: &mut Vec<String>, path: &str, value: &str) {
    lines.push(field(path, value));
}

fn field(path: &str, value: &str) -> String {
    format!("{path} [{length}]: {value}", length = value.len())
}

fn push_option(lines: &mut Vec<String>, path: &str, value: Option<&str>) {
    match value {
        Some(value) => {
            lines.push(format!("{path}.present: true"));
            push_field(lines, &format!("{path}.value"), value);
        }
        None => lines.push(format!("{path}.present: false")),
    }
}

fn push_list(lines: &mut Vec<String>, path: &str, values: &[String]) {
    push_usize(lines, &format!("{path}.len"), values.len());
    for (index, value) in values.iter().enumerate() {
        push_field(lines, &format!("{path}[{index}]"), value);
    }
}

fn push_bool(lines: &mut Vec<String>, path: &str, value: bool) {
    lines.push(format!("{path}: {value}"));
}

fn push_usize(lines: &mut Vec<String>, path: &str, value: usize) {
    lines.push(format!("{path}: {value}"));
}

fn visual_line_count(lines: &[String], width: u16) -> usize {
    if width == 0 {
        return 0;
    }
    Paragraph::new(
        lines
            .iter()
            .map(|line| Line::from(line.as_str()))
            .collect::<Vec<_>>(),
    )
    .wrap(Wrap { trim: false })
    .line_count(width)
}

fn inset(area: Rect, horizontal: u16, vertical: u16) -> Rect {
    let horizontal_total = horizontal.saturating_mul(2);
    let vertical_total = vertical.saturating_mul(2);
    Rect::new(
        area.x.saturating_add(horizontal.min(area.width)),
        area.y.saturating_add(vertical.min(area.height)),
        area.width.saturating_sub(horizontal_total),
        area.height.saturating_sub(vertical_total),
    )
}

fn bordered_inner(area: Rect) -> Rect {
    if area.width < 2 || area.height < 2 {
        return Rect::new(area.x, area.y, 0, 0);
    }
    Rect::new(
        area.x.saturating_add(1),
        area.y.saturating_add(1),
        area.width.saturating_sub(2),
        area.height.saturating_sub(2),
    )
}
