use gpui::{div, px, rgb, Context, IntoElement};
use gpui::prelude::*;

use crate::{
    dashboard::Dashboard,
    events::{run_status_color, run_status_label},
    theme,
};

pub(crate) fn sidebar() -> impl IntoElement {
    div()
        .w(px(224.0))
        .h_full()
        .flex_none()
        .p_5()
        .border_r_1()
        .border_color(rgb(theme::SIDEBAR_BORDER))
        .flex()
        .flex_col()
        .gap_6()
        .child(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(div().text_xl().font_weight(gpui::FontWeight::BOLD).child(theme::APP_NAME))
                .child(div().text_sm().text_color(rgb(theme::MUTED_TEXT)).child("Agent / LLM test harness")),
        )
        .child(nav_item("Overview", true))
        .child(nav_item("Runs", false))
        .child(nav_item("Test cases", false))
        .child(nav_item("Results", false))
        .child(div().mt_auto().text_sm().text_color(rgb(theme::FAINT_TEXT)).child("Local-first · v0.1.0"))
}

pub(crate) fn main_panel(dashboard: &Dashboard, cx: &mut Context<Dashboard>) -> impl IntoElement {
    let status = if dashboard.is_running { "Running" } else { "Ready" };
    let status_color = if dashboard.is_running { theme::WARNING } else { theme::SUCCESS };
    let run_count = dashboard.completed_runs.to_string();
    let pass_rate = if dashboard.completed_runs == 0 { "—".into() } else { format!("{}%", dashboard.passed_runs * 100 / dashboard.completed_runs) };
    div()
        .size_full().p_8().flex().flex_col().gap_6()
        .child(page_header(dashboard, cx))
        .child(div().flex().gap_4()
            .child(metric_card("Status", status, status_color))
            .child(metric_card("Runs this session", &run_count, theme::PRIMARY_LIGHT))
            .child(metric_card("Pass rate", &pass_rate, theme::WARNING)))
        .child(div().flex_1().min_h_0().flex().gap_4()
            .child(recent_runs(dashboard))
            .child(event_feed(dashboard)))
}

fn page_header(dashboard: &Dashboard, cx: &mut Context<Dashboard>) -> impl IntoElement {
    div().flex().items_center().justify_between()
        .child(div().flex().flex_col().gap_1()
            .child(div().text_2xl().font_weight(gpui::FontWeight::BOLD).child("Overview"))
            .child(div().text_sm().text_color(rgb(theme::MUTED_TEXT)).child("A local workspace for evaluating agents and models.")))
        .child(div().flex().gap_3()
            .child(div().id("run-assistant").px_4().py_2().rounded_md()
                .bg(rgb(if dashboard.is_running { theme::DISABLED } else { theme::PRIMARY }))
                .text_color(rgb(0xf8fafc)).cursor_pointer()
                .on_click(cx.listener(|this, _, _, cx| this.run_configured_assistant(cx)))
                .child(if dashboard.is_running { "Running…" } else { "Ask configured AI" }))
            .child(div().id("run-smoke").px_4().py_2().rounded_md()
                .bg(rgb(theme::PRIMARY_SELECTED)).text_color(rgb(theme::PRIMARY_LIGHT)).cursor_pointer()
                .on_click(cx.listener(|this, _, _, cx| this.run_smoke(cx)))
                .child("Run smoke")))
}

fn nav_item(label: &'static str, selected: bool) -> impl IntoElement {
    div().px_3().py_2().rounded_md()
        .when(selected, |item| item.bg(rgb(theme::PRIMARY_SELECTED)).text_color(rgb(theme::PRIMARY_LIGHT)))
        .when(!selected, |item| item.text_color(rgb(theme::MUTED_TEXT)))
        .child(label)
}

fn metric_card(label: &'static str, value: &str, accent: u32) -> impl IntoElement {
    div().flex_1().p_5().rounded_lg().bg(rgb(theme::PANEL)).border_1().border_color(rgb(theme::PANEL_BORDER)).flex().flex_col().gap_2()
        .child(div().text_sm().text_color(rgb(theme::MUTED_TEXT)).child(label))
        .child(div().text_2xl().font_weight(gpui::FontWeight::BOLD).text_color(rgb(accent)).child(value.to_string()))
}

fn recent_runs(dashboard: &Dashboard) -> impl IntoElement {
    let (status, color) = dashboard.latest_result.as_ref()
        .map(|result| (run_status_label(&result.status), run_status_color(&result.status)))
        .unwrap_or(("Not run", theme::MUTED_TEXT));
    panel("Recent runs", div().flex().flex_col().gap_3()
        .child(run_row("smoke", status, color))
        .child(run_row("agent-regression", "Not configured", theme::FAINT_TEXT))
        .child(run_row("provider-contract", "Not configured", theme::FAINT_TEXT)))
}

fn event_feed(dashboard: &Dashboard) -> impl IntoElement {
    let persistence_error = dashboard.persistence_error.clone();
    panel("Live event feed", div().flex().flex_col().gap_3().text_sm().text_color(rgb(theme::MUTED_TEXT))
        .when(dashboard.event_lines.is_empty(), |div| div.child("Waiting for a run to start."))
        .children(dashboard.event_lines.iter().rev().take(8).cloned())
        .when(persistence_error.is_some(), |div| div.text_color(rgb(theme::ERROR)).child(persistence_error.unwrap_or_default())))
}

fn panel(title: &'static str, content: impl IntoElement) -> impl IntoElement {
    div().flex_1().h_full().p_5().rounded_lg().bg(rgb(theme::PANEL)).border_1().border_color(rgb(theme::PANEL_BORDER)).flex().flex_col().gap_5()
        .child(div().text_lg().font_weight(gpui::FontWeight::BOLD).child(title))
        .child(content)
}

fn run_row(name: &'static str, status: &'static str, color: u32) -> impl IntoElement {
    div().flex().items_center().justify_between().p_3().rounded_md().bg(rgb(theme::BACKGROUND))
        .child(name)
        .child(div().text_sm().text_color(rgb(color)).child(status))
}
